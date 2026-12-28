mod files;
mod inline;
mod jobs;
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(test)]
mod tests;

use crate::attachments::SelectedAttachment;
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, ColorImage, Context, Frame, Key, Layout, Margin, Modal, Modifiers, RichText,
    TextureHandle, Ui, vec2,
};
pub(crate) use files::byte_size;
#[cfg(target_os = "macos")]
use files::show_document;
use files::{file_details, fit_image, save_copy};
pub use jobs::PreviewJobs;
#[cfg(test)]
pub(crate) use jobs::ReopenedFiles;
use jobs::{Load, Payload, Source};
pub(crate) use jobs::{Reopening, decode_image};
use meridian_core::domain::Message;
use meridian_server::transport::AttachmentReadInput;
use std::sync::{Arc, mpsc};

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
    Ready { body: Body, bytes: Arc<[u8]> },
    Error(String),
}

pub struct Preview {
    slides: Vec<Slide>,
    index: usize,
    status: Status,
    page: usize,
    pages: usize,
    pdf: Option<Arc<[u8]>>,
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
            Status::Ready {
                body: Body::Details(text),
                bytes,
            } => {
                Self::preview_details(ui, name, Some(bytes.len()), text, height);
            }
            Status::Error(text) => {
                Self::preview_details(ui, name, None, text, height);
            }
            Status::Unloaded | Status::Loading(_) => {
                ui.add_space((height - 42.0) / 2.0);
                ui.spinner();
                ui.label("Loading attachment…");
            }
        }
    }

    fn preview_details(ui: &mut Ui, name: &str, len: Option<usize>, text: &str, height: f32) {
        ui.add_space((height - 88.0) / 2.0);
        widgets::icon(ui, Icon::File, 32.0, theme::text_muted());
        if let Some(len) = len {
            ui.label(RichText::new(file_details(name, len)).font(theme::medium(13.0)));
        }
        ui.label(RichText::new(text).color(theme::text_muted()));
    }

    fn save(&mut self, context: &Context, name: &str, bytes: Arc<[u8]>) {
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
                    let _ = send.send(save_copy(&path, &bytes[..]).is_ok());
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
