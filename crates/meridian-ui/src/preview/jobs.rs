#[cfg(target_os = "macos")]
use super::macos;
use super::{Slide, Visual, inline};
use crate::attachments::{ImageJobs, SelectedAttachment, dimensions};
use crate::client::{is_private_endpoint, normalize_http_url};
use egui::{ColorImage, Context};
use image::ImageDecoder;
use meridian_core::domain::Message;
use meridian_server::attachments::{MAX_FILE_BYTES, read_file};
use meridian_server::transport::AttachmentReadInput;
use std::cell::RefCell;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use tokio::sync::oneshot;

#[derive(Clone)]
pub(super) enum Source {
    Draft(SelectedAttachment),
    Saved {
        locator: AttachmentReadInput,
        size: usize,
    },
}

const REOPEN_ATTEMPTS: usize = 4;
const REOPEN_PAUSE: Duration = Duration::from_millis(250);

pub(crate) type ReopenedFiles = Result<Vec<SelectedAttachment>, String>;

pub(crate) struct Reopening {
    pub(crate) files: mpsc::Receiver<ReopenedFiles>,
    pub(crate) _cancel_on_drop: oneshot::Sender<()>,
}

pub(super) struct Payload {
    pub(super) bytes: Arc<[u8]>,
    pub(super) visual: Visual,
}

pub(super) struct Load {
    pub(super) result: mpsc::Receiver<Result<Payload, String>>,
    pub(super) _cancel_on_drop: oneshot::Sender<()>,
}

#[derive(Clone)]
pub(super) struct Host {
    pub(super) url: reqwest::Url,
    token: String,
}

#[derive(Default)]
pub struct PreviewJobs {
    pub(super) host: Option<Host>,
    busy: Arc<AtomicBool>,
    pub(super) thumbnails: RefCell<inline::Thumbnails>,
}

struct PreviewWork(pub(super) Arc<AtomicBool>, pub(super) Context);

impl Drop for PreviewWork {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
        self.1.request_repaint();
    }
}

impl PreviewJobs {
    pub fn with_host(url: &str, token: String) -> Self {
        let host = reqwest::Url::parse(&format!("{}/attachments", normalize_http_url(url)))
            .ok()
            .filter(is_private_endpoint)
            .map(|url| Host { url, token });
        Self {
            host,
            ..Self::default()
        }
    }

    pub(crate) fn reopen(
        &self,
        context: &Context,
        message: &Message,
        images: &ImageJobs,
    ) -> Reopening {
        let (send, receive) = mpsc::sync_channel(1);
        let (cancel_on_drop, cancelled) = oneshot::channel();
        let (host, hold, context) = (self.host.clone(), images.hold(), context.clone());
        let files = message
            .attachments
            .iter()
            .enumerate()
            .map(|(index, file)| {
                let locator = AttachmentReadInput {
                    message_id: message.id.clone(),
                    index,
                };
                (file.name.clone(), locator, file.size)
            })
            .collect::<Vec<_>>();
        let _ = std::thread::Builder::new()
            .name("meridian-attachment-reopen".into())
            .spawn(move || {
                let fetched = async {
                    let mut reopened = Vec::new();
                    for (name, locator, size) in files {
                        let bytes = read_patiently(host.clone(), locator, size).await?;
                        reopened.push(hold(name, bytes)?);
                    }
                    Ok::<_, String>(reopened)
                };
                let reopened = preview_runtime().and_then(|runtime| {
                    runtime.block_on(async {
                        tokio::select! {
                            _ = cancelled => Err(CLOSED.into()),
                            reopened = fetched => reopened,
                        }
                    })
                });
                let _ = send.send(reopened);
                context.request_repaint();
            });
        Reopening {
            files: receive,
            _cancel_on_drop: cancel_on_drop,
        }
    }

    pub(super) fn load(
        &self,
        context: &Context,
        slide: &Slide,
        pdf: Option<Arc<[u8]>>,
        page: usize,
    ) -> Option<Load> {
        if self.busy.swap(true, Ordering::AcqRel) {
            return None;
        }
        let (send, receive) = mpsc::sync_channel(1);
        let (cancel_on_drop, mut cancelled) = oneshot::channel();
        let work = PreviewWork(self.busy.clone(), context.clone());
        let host = self.host.clone();
        let source = slide.source.clone();
        let name = slide.name.clone();
        let _ = std::thread::Builder::new()
            .name("meridian-attachment-preview".into())
            .spawn(move || {
                let _work = work;
                let result = pdf
                    .map_or_else(
                        || read_source(source, host, &mut cancelled).map(Arc::<[u8]>::from),
                        Ok,
                    )
                    .and_then(|bytes| {
                        if !matches!(
                            cancelled.try_recv(),
                            Err(oneshot::error::TryRecvError::Empty)
                        ) {
                            return Err(CLOSED.into());
                        }
                        let visual = inspect(&name, &bytes, page, &mut cancelled);
                        Ok(Payload { bytes, visual })
                    });
                let _ = send.send(result);
            });
        Some(Load {
            result: receive,
            _cancel_on_drop: cancel_on_drop,
        })
    }
}

pub(super) fn read_source(
    source: Source,
    host: Option<Host>,
    cancelled: &mut oneshot::Receiver<()>,
) -> Result<Vec<u8>, String> {
    match source {
        Source::Draft(SelectedAttachment::File { path, .. }) => {
            read_file(&path, MAX_FILE_BYTES).map(|(_, bytes)| bytes)
        }
        Source::Draft(SelectedAttachment::InMemory { file, .. }) => Ok(file.as_bytes().to_vec()),
        Source::Saved { locator, size } => preview_runtime()?.block_on(async {
            tokio::select! {
                _ = cancelled => Err(CLOSED.into()),
                result = read_saved(host, locator, size) => result.map_err(String::from),
            }
        }),
    }
}

const CLOSED: &str = "Preview was closed.";

fn preview_runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Couldn't start the attachment preview.".to_owned())
}

enum Miss {
    Passing(&'static str),
    Lasting(&'static str),
}

impl From<Miss> for String {
    fn from(miss: Miss) -> Self {
        let (Miss::Passing(reason) | Miss::Lasting(reason)) = miss;
        reason.to_owned()
    }
}

async fn read_patiently(
    host: Option<Host>,
    locator: AttachmentReadInput,
    size: usize,
) -> Result<Vec<u8>, Miss> {
    for _ in 1..REOPEN_ATTEMPTS {
        match read_saved(host.clone(), locator.clone(), size).await {
            Err(Miss::Passing(_)) => tokio::time::sleep(REOPEN_PAUSE).await,
            read => return read,
        }
    }
    read_saved(host, locator, size).await
}

async fn read_saved(
    host: Option<Host>,
    locator: AttachmentReadInput,
    size: usize,
) -> Result<Vec<u8>, Miss> {
    let host = host.ok_or(Miss::Lasting(
        "Connect over TLS or run Meridian locally to preview sent files.",
    ))?;
    if size > MAX_FILE_BYTES {
        return Err(Miss::Lasting("The attachment exceeds the preview limit."));
    }
    fetch(host, locator, size).await
}

async fn fetch(host: Host, locator: AttachmentReadInput, size: usize) -> Result<Vec<u8>, Miss> {
    let mut response = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| Miss::Lasting("Couldn't start the attachment preview."))?
        .get(host.url)
        .bearer_auth(host.token)
        .query(&locator)
        .send()
        .await
        .map_err(|_| Miss::Passing("Couldn't reach the Meridian host."))?;
    let status = response.status();
    if !status.is_success() {
        let failed = "The Meridian host couldn't load this attachment. Try again.";
        return Err(match status.as_u16() {
            404 => Miss::Lasting("This attachment is unavailable on the host."),
            401 | 403 => Miss::Lasting("The Meridian host denied access to this attachment."),
            408 | 429 | 500.. => Miss::Passing(failed),
            _ => Miss::Lasting(failed),
        });
    }
    let invalid = "The saved attachment size doesn't match the message.";
    if response
        .content_length()
        .is_some_and(|len| len != size as u64)
    {
        return Err(Miss::Lasting(invalid));
    }
    let mut bytes = Vec::with_capacity(size);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Miss::Passing("The attachment download was interrupted."))?
    {
        if chunk.len() > size - bytes.len() {
            return Err(Miss::Lasting(invalid));
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.len() != size {
        return Err(Miss::Lasting(invalid));
    }
    Ok(bytes)
}

const TEXT_BYTES: usize = 16 * 1024;
pub(super) const MAX_PREVIEW_SIDE: u32 = 2048;

fn inspect(
    _name: &str,
    bytes: &[u8],
    _page: usize,
    _cancelled: &mut oneshot::Receiver<()>,
) -> Visual {
    let image_error = match image::guess_format(bytes) {
        Ok(format) => match decode_image(bytes, format, MAX_PREVIEW_SIDE) {
            Ok((image, dimensions)) => return Visual::Image(image, dimensions),
            Err(error) => Some(error),
        },
        Err(_) => None,
    };
    if bytes.trim_ascii_start().starts_with(b"%PDF-") {
        #[cfg(target_os = "macos")]
        return match macos::pdf(bytes, _page) {
            Ok((image, count)) => Visual::Pdf(image, count),
            Err(message) => Visual::Details(message),
        };
        #[cfg(not(target_os = "macos"))]
        return Visual::Details("Inline PDF previews are not available on this platform.");
    }
    #[cfg(target_os = "macos")]
    if let Some(image) = macos::thumbnail(_name, bytes, MAX_PREVIEW_SIDE, _cancelled) {
        return Visual::Thumbnail(image);
    }
    if let Some(error) = image_error {
        return Visual::Details(error);
    }
    let prefix = &bytes[..bytes.len().min(TEXT_BYTES)];
    let text = match std::str::from_utf8(prefix) {
        Ok(text) => Some(text),
        Err(error) if bytes.len() > TEXT_BYTES && error.error_len().is_none() => {
            std::str::from_utf8(&prefix[..error.valid_up_to()]).ok()
        }
        Err(_) => None,
    };
    if let Some(text) = text.filter(|text| {
        !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    }) {
        if bytes.is_empty() {
            return Visual::Details("This file is empty.");
        }
        let mut text = text.to_owned();
        if bytes.len() > TEXT_BYTES {
            text.push_str("\n\n[Preview truncated]");
        }
        return Visual::Text(text);
    }
    Visual::Details("No inline preview is available for this file format.")
}

pub(crate) fn decode_image(
    bytes: &[u8],
    format: image::ImageFormat,
    max_side: u32,
) -> Result<(ColorImage, [u32; 2]), &'static str> {
    const INVALID: &str = "This image is damaged or its format isn't supported for inline preview.";
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(|_| INVALID)?;
    let (width, height) = decoder.dimensions();
    dimensions(width as usize, height as usize)
        .map_err(|_| "This image is too large to preview. Save a copy to view it at full size.")?;
    decoder.set_limits(limits).map_err(|_| INVALID)?;
    let orientation = decoder.orientation().map_err(|_| INVALID)?;
    let image = image::DynamicImage::from_decoder(decoder).map_err(|_| INVALID)?;
    let mut image = if width.max(height) > max_side {
        image.thumbnail(max_side, max_side)
    } else {
        image
    };
    image.apply_orientation(orientation);
    let rgba = image.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok((
        ColorImage::from_rgba_unmultiplied(size, &rgba),
        [width, height],
    ))
}

#[cfg(target_os = "macos")]
pub(super) fn native_image(name: &str) -> bool {
    ext_in(
        name,
        &[
            "heic", "heif", "avif", "svg", "psd", "dng", "cr2", "nef", "arw", "icns",
        ],
    )
}

#[cfg(not(target_os = "macos"))]
pub(super) fn native_image(_: &str) -> bool {
    false
}

pub(super) fn ext_in(name: &str, extensions: &[&str]) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        extensions
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}
