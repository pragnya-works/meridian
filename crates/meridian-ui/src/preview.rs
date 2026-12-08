use crate::attachments::{SelectedAttachment, dimensions};
use crate::client::{is_private_endpoint, normalize_http_url};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, ColorImage, Context, Frame, Key, Layout, Margin, Modal, Modifiers, RichText,
    TextureHandle, Ui, vec2,
};
use image::ImageDecoder;
use meridian_core::domain::Message;
use meridian_server::attachments::{MAX_FILE_BYTES, read_file};
use meridian_server::transport::AttachmentReadInput;
use std::cell::RefCell;
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;
use tokio::sync::oneshot;

mod inline;
#[cfg(target_os = "macos")]
pub(crate) mod macos;

#[derive(Clone)]
enum Source {
    Draft(SelectedAttachment),
    Saved {
        locator: AttachmentReadInput,
        size: usize,
    },
}

struct Slide {
    name: String,
    source: Source,
}

enum Visual {
    Image(ColorImage, [u32; 2]),
    #[cfg(target_os = "macos")]
    Pdf(ColorImage, usize),
    #[cfg(target_os = "macos")]
    Thumbnail(ColorImage),
    Text(String),
    Details(&'static str),
}

struct Payload {
    bytes: Arc<Vec<u8>>,
    visual: Visual,
}

struct Load {
    result: mpsc::Receiver<Result<Payload, String>>,
    _cancel_on_drop: oneshot::Sender<()>,
}

#[derive(Clone)]
struct Host {
    url: reqwest::Url,
    token: String,
}

#[derive(Default)]
pub struct PreviewJobs {
    host: Option<Host>,
    busy: Arc<AtomicBool>,
    thumbnails: RefCell<inline::Thumbnails>,
}

struct PreviewWork(Arc<AtomicBool>, Context);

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

    fn load(
        &self,
        context: &Context,
        slide: &Slide,
        pdf: Option<Arc<Vec<u8>>>,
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
                        || read_source(source, host, &mut cancelled).map(Arc::new),
                        Ok,
                    )
                    .and_then(|bytes| {
                        if !matches!(
                            cancelled.try_recv(),
                            Err(oneshot::error::TryRecvError::Empty)
                        ) {
                            return Err("Preview was closed.".into());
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

fn read_source(
    source: Source,
    host: Option<Host>,
    cancelled: &mut oneshot::Receiver<()>,
) -> Result<Vec<u8>, String> {
    match source {
        Source::Draft(SelectedAttachment::File { path, .. }) => {
            read_file(&path, MAX_FILE_BYTES).map(|(_, bytes)| bytes)
        }
        Source::Draft(SelectedAttachment::PastedImage { png, .. }) => Ok(png.as_bytes().to_vec()),
        Source::Saved { locator, size } => {
            let host =
                host.ok_or("Connect over TLS or run Meridian locally to preview sent files.")?;
            if size > MAX_FILE_BYTES {
                return Err("The attachment exceeds the preview limit.".into());
            }
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "Couldn't start the attachment preview.")?
                .block_on(async {
                    tokio::select! {
                        _ = cancelled => Err("Preview was closed.".into()),
                        result = fetch(host, locator, size) => result,
                    }
                })
        }
    }
}

async fn fetch(host: Host, locator: AttachmentReadInput, size: usize) -> Result<Vec<u8>, String> {
    let mut response = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Couldn't start the attachment preview.")?
        .get(host.url)
        .bearer_auth(host.token)
        .query(&locator)
        .send()
        .await
        .map_err(|_| "Couldn't reach the Meridian host.")?;
    if !response.status().is_success() {
        return Err(match response.status().as_u16() {
            404 => "This attachment is unavailable on the host.",
            401 | 403 => "The Meridian host denied access to this attachment.",
            _ => "The Meridian host couldn't load this attachment. Try again.",
        }
        .into());
    }
    let invalid = "The saved attachment size doesn't match the message.";
    if response
        .content_length()
        .is_some_and(|len| len != size as u64)
    {
        return Err(invalid.into());
    }
    let mut bytes = Vec::with_capacity(size);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "The attachment download was interrupted.")?
    {
        if chunk.len() > size - bytes.len() {
            return Err(invalid.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.len() != size {
        return Err(invalid.into());
    }
    Ok(bytes)
}

const TEXT_BYTES: usize = 16 * 1024;
const MAX_PREVIEW_SIDE: u32 = 2048;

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
fn native_image(name: &str) -> bool {
    ext_in(
        name,
        &[
            "heic", "heif", "avif", "svg", "psd", "dng", "cr2", "nef", "arw", "icns",
        ],
    )
}

#[cfg(not(target_os = "macos"))]
fn native_image(_: &str) -> bool {
    false
}

fn ext_in(name: &str, extensions: &[&str]) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        extensions
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

enum Body {
    Image(TextureHandle, [u32; 2]),
    #[cfg(target_os = "macos")]
    Pdf(TextureHandle),
    #[cfg(target_os = "macos")]
    Thumbnail(TextureHandle),
    Text(String),
    Details(&'static str),
}

enum Status {
    Unloaded,
    Loading(Load),
    Ready { body: Body, bytes: Arc<Vec<u8>> },
    Error(String),
}

pub struct Preview {
    slides: Vec<Slide>,
    index: usize,
    status: Status,
    page: usize,
    pages: usize,
    pdf: Option<Arc<Vec<u8>>>,
    fit_width: bool,
    saving: Option<mpsc::Receiver<bool>>,
    save_note: Option<&'static str>,
}

impl Preview {
    pub(crate) fn draft(files: &[SelectedAttachment], index: usize) -> Self {
        Self::new(
            files
                .iter()
                .map(|file| Slide {
                    name: file.name().into(),
                    source: Source::Draft(file.clone()),
                })
                .collect(),
            index,
        )
    }

    pub(crate) fn sent(message: &Message, index: usize) -> Self {
        Self::new(
            message
                .attachments
                .iter()
                .enumerate()
                .map(|(index, attachment)| Slide {
                    name: attachment.name.clone(),
                    source: Source::Saved {
                        locator: AttachmentReadInput {
                            message_id: message.id.clone(),
                            index,
                        },
                        size: attachment.size,
                    },
                })
                .collect(),
            index,
        )
    }

    fn new(slides: Vec<Slide>, index: usize) -> Self {
        Self {
            slides,
            index,
            status: Status::Unloaded,
            page: 0,
            pages: 0,
            pdf: None,
            fit_width: false,
            saving: None,
            save_note: None,
        }
    }

    fn update(&mut self, context: &Context, jobs: &PreviewJobs) {
        if matches!(self.status, Status::Unloaded)
            && let Some(job) = jobs.load(
                context,
                &self.slides[self.index],
                self.pdf.clone(),
                self.page,
            )
        {
            self.status = Status::Loading(job);
        }
        if let Status::Loading(load) = &self.status {
            let result = match load.result.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Couldn't prepare the attachment preview.".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.status = match result {
                    Ok(Payload { bytes, visual }) => {
                        let texture = |pixels| {
                            context.load_texture(
                                "attachment-preview",
                                pixels,
                                egui::TextureOptions::LINEAR,
                            )
                        };
                        let body = match visual {
                            Visual::Image(pixels, size) => Body::Image(texture(pixels), size),
                            #[cfg(target_os = "macos")]
                            Visual::Pdf(pixels, count) => {
                                self.pages = count;
                                self.pdf = Some(bytes.clone());
                                Body::Pdf(texture(pixels))
                            }
                            #[cfg(target_os = "macos")]
                            Visual::Thumbnail(pixels) => Body::Thumbnail(texture(pixels)),
                            Visual::Text(text) => Body::Text(text),
                            Visual::Details(message) => Body::Details(message),
                        };
                        Status::Ready { body, bytes }
                    }
                    Err(error) => Status::Error(error),
                };
            }
        }
        if let Some(save) = &self.saving {
            match save.try_recv() {
                Ok(true) => {
                    self.save_note = Some("Copy saved.");
                    self.saving = None;
                }
                Ok(false) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.save_note = Some("Couldn't save the copy.");
                    self.saving = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    pub(crate) fn show(&mut self, context: &Context, jobs: &PreviewJobs) -> bool {
        self.update(context, jobs);
        let length = self.slides.len();
        let mut next = self.index;
        let mut page = self.page;
        let modal = Modal::new(egui::Id::unique("attachment-preview"))
            .frame(
                Frame::new()
                    .fill(theme::raised())
                    .stroke(egui::Stroke::new(1.0, theme::border_strong()))
                    .corner_radius(theme::RADIUS_XL)
                    .inner_margin(Margin::same(16))
                    .shadow(theme::popup_shadow()),
            )
            .show(context, |ui| {
                let width = (context.content_rect().width() - 88.0).clamp(280.0, 1040.0);
                let height = (context.content_rect().height() - 230.0).clamp(160.0, 720.0);
                ui.set_width(width);
                let name = self.slides[self.index].name.as_str();
                let close = ui
                    .horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(width - 52.0);
                            widgets::caption(ui, "Attachment preview");
                            widgets::truncated(
                                ui,
                                RichText::new(name)
                                    .font(theme::medium(16.0))
                                    .color(theme::text_strong()),
                            )
                            .on_hover_text(name);
                        });
                        widgets::icon_button(ui, Icon::Cross, 36.0, "Close preview").clicked()
                    })
                    .inner;
                ui.add_space(8.0);
                Frame::new()
                    .fill(theme::code())
                    .corner_radius(10)
                    .show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            vec2(width, height),
                            Layout::top_down(Align::Center),
                            |ui| {
                                ui.set_min_size(vec2(width, height));
                                self.body(ui, name, width, height);
                            },
                        );
                    });
                if self.pages > 0 {
                    ui.horizontal(|ui| {
                        if self.pages > 1 {
                            ui.add_enabled_ui(self.page > 0, |ui| {
                                if widgets::icon_button(
                                    ui,
                                    Icon::ChevronLeft,
                                    28.0,
                                    "Previous page",
                                )
                                .clicked()
                                {
                                    page = self.page - 1;
                                }
                            });
                        }
                        ui.label(format!("Page {} of {}", self.page + 1, self.pages));
                        if self.pages > 1 {
                            ui.add_enabled_ui(self.page + 1 < self.pages, |ui| {
                                if widgets::icon_button(ui, Icon::ChevronRight, 28.0, "Next page")
                                    .clicked()
                                {
                                    page = self.page + 1;
                                }
                            });
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let label = if self.fit_width {
                                "Fit page"
                            } else {
                                "Fit width"
                            };
                            if widgets::button(ui, ButtonKind::Ghost, None, label).clicked() {
                                self.fit_width = !self.fit_width;
                            }
                        });
                    });
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if length > 1 {
                        ui.add_enabled_ui(self.index > 0, |ui| {
                            if widgets::icon_button(
                                ui,
                                Icon::ChevronLeft,
                                36.0,
                                "Previous attachment",
                            )
                            .clicked()
                            {
                                next = self.index - 1;
                            }
                        });
                        ui.label(
                            RichText::new(format!("{} of {length}", self.index + 1))
                                .color(theme::text_strong()),
                        );
                        ui.add_enabled_ui(self.index + 1 < length, |ui| {
                            if widgets::icon_button(ui, Icon::ChevronRight, 36.0, "Next attachment")
                                .clicked()
                            {
                                next = self.index + 1;
                            }
                        });
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Status::Ready { bytes, .. } = &self.status
                            && ui
                                .add_enabled_ui(self.saving.is_none(), |ui| {
                                    widgets::button(
                                        ui,
                                        ButtonKind::Secondary,
                                        Some(Icon::Download),
                                        "Save a copy",
                                    )
                                    .clicked()
                                })
                                .inner
                        {
                            let name = self.slides[self.index].name.clone();
                            self.save(context, &name, bytes.clone());
                        }
                        if let Some(note) = self.save_note {
                            ui.label(RichText::new(note).color(theme::text_muted()));
                        }
                    });
                });
                close
            });
        if modal.inner || modal.should_close() {
            return true;
        }
        context.input_mut(|input| {
            if input.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                next = self.index.saturating_sub(1);
            } else if input.consume_key(Modifiers::NONE, Key::ArrowRight) {
                next = (self.index + 1).min(length - 1);
            }
        });
        if next != self.index {
            self.index = next;
            self.page = 0;
            self.pages = 0;
            self.pdf = None;
            self.fit_width = false;
            self.status = Status::Unloaded;
            self.save_note = None;
            context.request_repaint();
        } else if page != self.page {
            self.page = page;
            self.status = Status::Unloaded;
            self.save_note = None;
            context.request_repaint();
        }
        false
    }

    fn body(&self, ui: &mut Ui, name: &str, width: f32, height: f32) {
        match &self.status {
            Status::Ready {
                body: Body::Image(texture, [w, h]),
                ..
            } => {
                fit_image(
                    ui,
                    texture,
                    width,
                    height,
                    format!("Preview of {name}, {w} × {h} pixels"),
                );
            }
            #[cfg(target_os = "macos")]
            Status::Ready {
                body: Body::Pdf(texture),
                ..
            } => {
                let alt = format!("Page {} of {}: {name}", self.page + 1, self.pages);
                if self.fit_width {
                    show_document(ui, texture, width, height, (self.index, self.page), alt);
                } else {
                    fit_image(ui, texture, width, height, alt);
                }
            }
            #[cfg(target_os = "macos")]
            Status::Ready {
                body: Body::Thumbnail(texture),
                ..
            } => {
                fit_image(
                    ui,
                    texture,
                    width,
                    height,
                    format!("System preview of {name}"),
                );
            }
            Status::Ready {
                body: Body::Text(text),
                ..
            } => {
                Frame::new().inner_margin(Margin::same(14)).show(ui, |ui| {
                    egui::ScrollArea::both()
                        .id_salt(self.index)
                        .max_height(height - 28.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(text).font(theme::mono(13.0)))
                                    .extend(),
                            );
                        });
                });
            }
            status => {
                if matches!(status, Status::Unloaded | Status::Loading(_)) {
                    ui.add_space((height - 42.0) / 2.0);
                    ui.spinner();
                    ui.label("Loading attachment…");
                } else {
                    ui.add_space((height - 88.0) / 2.0);
                    widgets::icon(ui, Icon::File, 32.0, theme::text_muted());
                    let text = match status {
                        Status::Error(text) => text.as_str(),
                        Status::Ready {
                            body: Body::Details(text),
                            bytes,
                        } => {
                            ui.label(
                                RichText::new(file_details(name, bytes.len()))
                                    .font(theme::medium(13.0)),
                            );
                            text
                        }
                        _ => unreachable!(),
                    };
                    ui.label(RichText::new(text).color(theme::text_muted()));
                }
            }
        }
    }

    fn save(&mut self, context: &Context, name: &str, bytes: Arc<Vec<u8>>) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Save attachment copy")
            .set_file_name(name)
            .save_file()
        {
            let (send, receive) = mpsc::sync_channel(1);
            let context = context.clone();
            if std::thread::Builder::new()
                .name("meridian-save-attachment".into())
                .spawn(move || {
                    let _ = send.send(save_copy(&path, bytes.as_slice()).is_ok());
                    context.request_repaint();
                })
                .is_ok()
            {
                self.saving = Some(receive);
                self.save_note = Some("Saving…");
            } else {
                self.save_note = Some("Couldn't save the copy.");
            }
        }
    }
}

fn fit_image(ui: &mut Ui, texture: &TextureHandle, width: f32, height: f32, alt: String) {
    let size = texture.size_vec2();
    let factor = ((width - 24.0) / size.x).min((height - 24.0) / size.y);
    let size = size * factor;
    ui.add_space((height - size.y) / 2.0);
    ui.add(
        egui::Image::new(texture)
            .fit_to_exact_size(size)
            .alt_text(alt),
    );
}

#[cfg(target_os = "macos")]
fn show_document(
    ui: &mut Ui,
    texture: &TextureHandle,
    width: f32,
    height: f32,
    id: (usize, usize),
    alt: String,
) {
    let size = texture.size_vec2();
    let size = size * ((width.min(784.0) - 32.0) / size.x).min((height * 1.65) / size.y);
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(((height - size.y) / 2.0).max(12.0));
                ui.add(
                    egui::Image::new(texture)
                        .fit_to_exact_size(size)
                        .alt_text(alt),
                );
                ui.add_space(12.0);
            });
        });
}

fn extension(name: &str) -> Option<&str> {
    name.rsplit_once('.').map(|(_, ext)| ext).filter(|ext| {
        !ext.is_empty() && ext.len() <= 12 && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

fn file_details(name: &str, size: usize) -> String {
    let format = extension(name).map_or("File".to_owned(), |ext| {
        format!("{} file", ext.to_ascii_uppercase())
    });
    format!("{format} · {size} bytes")
}

/// The line under an attachment's name: its kind, and its size when known,
/// such as "PDF · 2.4 MiB".
pub(crate) fn tile_detail(name: &str, size: Option<usize>) -> String {
    let kind = extension(name).map_or("File".to_owned(), str::to_ascii_uppercase);
    match size {
        Some(size) => format!("{kind} · {}", byte_size(size)),
        None => kind,
    }
}

/// Binary units, matching how the attachment limits are stated.
pub(crate) fn byte_size(bytes: usize) -> String {
    match bytes {
        1 => return "1 byte".to_owned(),
        0..1024 => return format!("{bytes} bytes"),
        _ => {}
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = "KiB";
    for larger in ["MiB", "GiB"] {
        // Promote before rounding could print "1024 KiB".
        if value < 1023.5 {
            break;
        }
        value /= 1024.0;
        unit = larger;
    }
    if value < 9.95 {
        format!("{value:.1} {unit}")
    } else {
        format!("{value:.0} {unit}")
    }
}

fn save_copy(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "attachment copy has no directory",
        )
    })?)?;
    file.write_all(bytes)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(crate) fn icon_for(name: &str) -> Icon {
    if native_image(name)
        || ext_in(
            name,
            &[
                "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico",
            ],
        )
    {
        Icon::Image
    } else {
        Icon::File
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_details_name_the_kind_and_a_readable_size() {
        assert_eq!(tile_detail("Spec – résumé.pdf", Some(39)), "PDF · 39 bytes");
        assert_eq!(tile_detail("notes.txt", Some(1)), "TXT · 1 byte");
        assert_eq!(tile_detail("archive.tar.gz", None), "GZ");
        assert_eq!(tile_detail("Makefile", Some(2)), "File · 2 bytes");
        assert_eq!(tile_detail("odd.ext with space", None), "File");
        assert_eq!(tile_detail("trailing.", None), "File");
    }

    #[test]
    fn byte_sizes_use_binary_units_without_rounding_up_to_the_next_unit() {
        let cases = [
            (0, "0 bytes"),
            (1023, "1023 bytes"),
            (1024, "1.0 KiB"),
            (1536, "1.5 KiB"),
            (10_188, "9.9 KiB"),
            (10_189, "10 KiB"),
            (48 * 1024, "48 KiB"),
            (1023 * 1024, "1023 KiB"),
            (1023 * 1024 + 600, "1.0 MiB"),
            (1024 * 1024 - 1, "1.0 MiB"),
            (MAX_FILE_BYTES, "16 MiB"),
            (20 * 1024 * 1024 * 1024, "20 GiB"),
        ];
        for (bytes, label) in cases {
            assert_eq!(byte_size(bytes), label, "{bytes} bytes");
        }
    }
}
