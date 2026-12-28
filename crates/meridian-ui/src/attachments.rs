use meridian_server::attachments::{AttachmentUpload, LIMITS, MAX_FILE_BYTES, read_file};
use std::fmt;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    mpsc,
};

#[derive(Clone)]
pub enum SelectedAttachment {
    File { path: PathBuf, selection: u64 },
    InMemory { name: String, file: Arc<HeldFile> },
}

pub struct HeldFile {
    selection: u64,
    bytes: Vec<u8>,
    retained: Arc<AtomicUsize>,
}

impl HeldFile {
    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn len(&self) -> usize {
        self.bytes.len()
    }

    fn new(bytes: Vec<u8>, retained: Arc<AtomicUsize>) -> Result<Self, String> {
        retained
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                let next = used + bytes.capacity();
                (next <= MAX_RETAINED_BYTES).then_some(next)
            })
            .map_err(|_| {
                "Too many files are held in drafts. Send or remove some before adding another."
                    .to_owned()
            })?;
        Ok(Self {
            selection: next_selection(),
            bytes,
            retained,
        })
    }
}

impl Drop for HeldFile {
    fn drop(&mut self) {
        self.retained
            .fetch_sub(self.bytes.capacity(), Ordering::Release);
    }
}

impl fmt::Debug for SelectedAttachment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("Attachment")
            .field(&self.name())
            .finish()
    }
}

impl SelectedAttachment {
    pub(crate) fn file(path: PathBuf) -> Self {
        Self::File {
            path,
            selection: next_selection(),
        }
    }

    pub(crate) fn selection(&self) -> u64 {
        match self {
            Self::File { selection, .. } => *selection,
            Self::InMemory { file, .. } => file.selection,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::File { path, .. } => path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Attachment"),
            Self::InMemory { name, .. } => name,
        }
    }

    pub(crate) fn known_size(&self) -> Option<usize> {
        match self {
            Self::File { .. } => None,
            Self::InMemory { file, .. } => Some(file.len()),
        }
    }

    pub(crate) fn same_selection(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File { path: left, .. }, Self::File { path: right, .. }) => left == right,
            (Self::InMemory { file: left, .. }, Self::InMemory { file: right, .. }) => {
                Arc::ptr_eq(left, right)
            }
            _ => false,
        }
    }

    pub(crate) fn is_copy_of(&self, other: &HeldFile, name: &str) -> bool {
        self.name() == name
            && match self {
                Self::File { path, .. } => {
                    read_file(path, other.len()).is_ok_and(|(_, bytes)| bytes == other.bytes)
                }
                Self::InMemory { file, .. } => file.bytes == other.bytes,
            }
    }

    pub(crate) fn upload(&self, remaining: usize) -> Result<(AttachmentUpload, usize), String> {
        match self {
            Self::File { path, .. } => AttachmentUpload::read(path, remaining),
            Self::InMemory { name, file } => {
                AttachmentUpload::from_bytes(name, &file.bytes, remaining)
            }
        }
    }
}

fn next_selection() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(crate) enum ImageSource {
    Event(Arc<egui::ColorImage>),
    Clipboard,
}

#[cfg(target_os = "macos")]
pub(crate) fn translate_clipboard_keys(input: &mut egui::RawInput) {
    use egui::{Event, Key, Modifiers};

    for event in &mut input.events {
        let Event::Key {
            key,
            modifiers,
            pressed: true,
            ..
        } = *event
        else {
            continue;
        };
        *event = match key {
            Key::Cut => Event::Cut,
            Key::Copy => Event::Copy,
            Key::X if modifiers.command_only() => Event::Cut,
            Key::C if modifiers.command_only() => Event::Copy,
            Key::V | Key::Paste if key == Key::Paste || modifiers.command_only() => {
                match arboard::Clipboard::new()
                    .and_then(|mut clipboard| clipboard.get_text())
                    .ok()
                    .filter(|text| !text.is_empty())
                {
                    Some(text) => Event::Paste(text.replace("\r\n", "\n")),
                    None => Event::Key {
                        key: Key::Paste,
                        physical_key: None,
                        modifiers: Modifiers::NONE,
                        pressed: true,
                        repeat: false,
                    },
                }
            }
            _ => continue,
        };
    }
}

#[derive(Default)]
pub struct ImageJobs {
    busy: Arc<AtomicBool>,
    retained: Arc<AtomicUsize>,
}

pub(crate) type ImageResult = Result<Arc<HeldFile>, String>;

impl ImageJobs {
    pub(crate) fn hold(
        &self,
    ) -> impl Fn(String, Vec<u8>) -> Result<SelectedAttachment, String> + use<> {
        let retained = self.retained.clone();
        move |name, bytes| {
            let file = Arc::new(HeldFile::new(bytes, retained.clone())?);
            Ok(SelectedAttachment::InMemory { name, file })
        }
    }

    pub(crate) fn prepare(
        &self,
        source: ImageSource,
        context: egui::Context,
    ) -> Result<mpsc::Receiver<ImageResult>, String> {
        if self.busy.swap(true, Ordering::AcqRel) {
            return Err("An image is already being prepared. Try again in a moment.".into());
        }
        let (send, recv) = mpsc::sync_channel(1);
        struct Reset(Arc<AtomicBool>);
        impl Drop for Reset {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let busy = Reset(self.busy.clone());
        let retained = self.retained.clone();
        std::thread::Builder::new()
            .name("meridian-clipboard-image".into())
            .spawn(move || {
                let result = encode(source)
                    .and_then(|png| HeldFile::new(png, retained))
                    .map(Arc::new);
                drop(busy);
                let _ = send.send(result);
                context.request_repaint();
            })
            .map_err(|_| "Could not start preparing the pasted image.".to_owned())?;
        Ok(recv)
    }
}

const MAX_IMAGE_PIXELS: usize = 16 * 1024 * 1024;
const MAX_RETAINED_BYTES: usize = 128 * 1024 * 1024;
const IMAGE_SIZE_ERROR: &str = "Pasted image is too large. Resize it or attach it as a file.";

pub(crate) fn dimensions(width: usize, height: usize) -> Result<usize, String> {
    width
        .checked_mul(height)
        .filter(|&pixels| {
            pixels > 0 && pixels <= MAX_IMAGE_PIXELS && width <= 8192 && height <= 8192
        })
        .ok_or_else(|| IMAGE_SIZE_ERROR.to_owned())
}

fn encode(source: ImageSource) -> Result<Vec<u8>, String> {
    match source {
        ImageSource::Event(image) => {
            let [width, height] = image.size;
            if dimensions(width, height)? != image.pixels.len() {
                return Err("The clipboard contains an invalid image.".into());
            }
            encode_png(width, height, |writer| {
                let mut row = Vec::with_capacity(width * 4);
                for colors in image.pixels.chunks_exact(width) {
                    row.clear();
                    row.extend(
                        colors
                            .iter()
                            .flat_map(|color| color.to_srgba_unmultiplied()),
                    );
                    writer.write_all(&row)?;
                }
                Ok(())
            })
        }
        ImageSource::Clipboard => {
            #[cfg(target_os = "macos")]
            if let Some(png) = read_pasteboard_png()? {
                return Ok(png);
            }
            let mut clipboard =
                arboard::Clipboard::new().map_err(|_| "Could not open the clipboard.")?;
            let image = clipboard.get_image().map_err(|error| match error {
                arboard::Error::ContentNotAvailable => "The clipboard does not contain an image.",
                _ => "Could not read the image from the clipboard.",
            })?;
            if dimensions(image.width, image.height)? * 4 != image.bytes.len() {
                return Err("The clipboard contains an invalid image.".into());
            }
            encode_png(image.width, image.height, |writer| {
                writer.write_all(&image.bytes)
            })
        }
    }
}

#[cfg(target_os = "macos")]
fn read_pasteboard_png() -> Result<Option<Vec<u8>>, String> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG};

    objc2::rc::autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        // SAFETY: the pasteboard is a live AppKit object inside this autorelease pool, and the
        // OS-defined PNG type is a valid pasteboard type for this message.
        let Some(data) = (unsafe { pasteboard.dataForType(NSPasteboardTypePNG) }) else {
            return Ok(None);
        };
        if data.len() > MAX_FILE_BYTES {
            return Err(IMAGE_SIZE_ERROR.into());
        }
        // SAFETY: the returned immutable data object is not mutated while borrowed, and the
        // slice is used only inside the autorelease pool that keeps the object alive.
        let bytes = unsafe { data.as_bytes_unchecked() };
        let mut decoder = png::Decoder::new(io::Cursor::new(bytes));
        let header = decoder
            .read_header_info()
            .map_err(|_| "The clipboard contains an invalid PNG.")?;
        dimensions(header.width as usize, header.height as usize)?;
        Ok(Some(bytes.to_vec()))
    })
}

fn encode_png(
    width: usize,
    height: usize,
    write_pixels: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> Result<Vec<u8>, String> {
    #[derive(Default)]
    struct BoundedPng(Vec<u8>, bool);
    impl Write for BoundedPng {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > MAX_FILE_BYTES - self.0.len() {
                self.1 = true;
                return Err(io::Error::other("image exceeds attachment limit"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut png = BoundedPng::default();
    let write = (|| -> Result<(), png::EncodingError> {
        let mut encoder = png::Encoder::new(&mut png, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header()?;
        let mut stream = writer.stream_writer()?;
        write_pixels(&mut stream)?;
        stream.finish()?;
        writer.finish()
    })();
    write.map_err(|_| {
        if png.1 {
            LIMITS.into()
        } else {
            "Could not encode the pasted image.".to_owned()
        }
    })?;
    Ok(png.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_budget_releases_memory_on_last_reference_only() {
        let retained = Arc::new(AtomicUsize::new(MAX_RETAINED_BYTES - 1));
        let image = Arc::new(HeldFile::new(vec![0], retained.clone()).unwrap());
        let retry = image.clone();
        drop(image);
        assert!(HeldFile::new(vec![0], retained.clone()).is_err());
        drop(retry);
        assert!(HeldFile::new(vec![0], retained).is_ok());
    }

    #[test]
    fn accepts_maximum_image_area_and_rejects_overflow_and_oversized_png() {
        assert_eq!(dimensions(4096, 4096), Ok(MAX_IMAGE_PIXELS));
        assert!(dimensions(4097, 4096).is_err());
        assert!(dimensions(8193, 1).is_err());
        assert!(dimensions(usize::MAX, 2).is_err());
        assert!(dimensions(1, 0).is_err());

        let image = Arc::new(egui::ColorImage::filled([4096, 4096], egui::Color32::WHITE));
        let png = encode(ImageSource::Event(image)).unwrap();
        let reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        assert_eq!(reader.info().size(), (4096, 4096));

        let mut state = 0x71e4_d26b_u32;
        let rejected = encode_png(4096, 4096, |writer| {
            let mut row = [0; 4096 * 4];
            for _ in 0..4096 {
                for pixel in row.as_chunks_mut::<4>().0 {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    pixel.copy_from_slice(&state.to_le_bytes());
                }
                writer.write_all(&row)?;
            }
            Ok(())
        });
        assert_eq!(rejected.unwrap_err(), LIMITS);
    }
}
