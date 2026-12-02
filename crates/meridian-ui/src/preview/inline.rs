use super::{Host, PreviewJobs, Source, decode_image, icon_for, native_image, read_source};
use crate::attachments::SelectedAttachment;
use crate::widgets::{self, Icon};
use egui::{ColorImage, Rect, Response, TextureHandle, TextureOptions, Ui, vec2};
use meridian_core::{domain::Message, ids::MessageId};
use meridian_server::attachments::{MAX_FILE_BYTES, read_file_if};
use meridian_server::transport::AttachmentReadInput;
use std::collections::VecDeque;
use std::sync::mpsc::{self, TryRecvError};
use tokio::sync::oneshot;

const THUMBNAIL_SIDE: u32 = 256;
const CACHE_ENTRIES: usize = 64;

#[derive(PartialEq, Eq)]
enum Key {
    Draft(u64),
    Saved(MessageId, usize),
}

struct Pending {
    key: Key,
    result: mpsc::Receiver<Option<ColorImage>>,
    _cancel_on_drop: oneshot::Sender<()>,
}

/// Retains at most 16 MiB of thumbnail pixels and runs at most one decode
/// at a time, separately from the full-size preview.
#[derive(Default)]
pub(super) struct Thumbnails {
    recent: VecDeque<(Key, Option<TextureHandle>)>,
    pending: Option<Pending>,
}

impl Thumbnails {
    fn get(
        &mut self,
        ui: &Ui,
        key: Key,
        name: &str,
        source: impl FnOnce() -> Source,
        host: Option<&Host>,
    ) -> Option<TextureHandle> {
        if !ui.is_rect_visible(Rect::from_min_size(
            ui.next_widget_position(),
            vec2(104.0, 80.0),
        )) {
            return None;
        }
        if let Some(pending) = &self.pending
            && let result @ (Ok(_) | Err(TryRecvError::Disconnected)) = pending.result.try_recv()
        {
            let finished = self.pending.take().unwrap();
            let texture = result.ok().flatten().map(|image| {
                ui.ctx()
                    .load_texture("attachment thumbnail", image, TextureOptions::LINEAR)
            });
            if self.recent.len() >= CACHE_ENTRIES {
                self.recent.pop_back();
            }
            self.recent.push_front((finished.key, texture));
        }
        if let Some(index) = self.recent.iter().position(|(cached, _)| *cached == key) {
            let entry = self.recent.remove(index).unwrap();
            let texture = entry.1.clone();
            self.recent.push_front(entry);
            return texture;
        }
        if self.pending.is_none() {
            let (send, result) = mpsc::sync_channel(1);
            let (cancel, mut cancelled) = oneshot::channel();
            let context = ui.ctx().clone();
            let name = name.to_owned();
            let source = source();
            let host = host.cloned();
            if std::thread::Builder::new()
                .name("meridian-attachment-thumbnail".into())
                .spawn(move || {
                    let image = load(&name, source, host, &mut cancelled);
                    let _ = send.send(image);
                    context.request_repaint();
                })
                .is_ok()
            {
                self.pending = Some(Pending {
                    key,
                    result,
                    _cancel_on_drop: cancel,
                });
            }
        }
        None
    }
}

impl PreviewJobs {
    pub(crate) fn draft_button(&self, ui: &mut Ui, file: &SelectedAttachment) -> Response {
        let name = file.name();
        let texture = self.thumbnails.borrow_mut().get(
            ui,
            Key::Draft(file.selection()),
            name,
            || Source::Draft(file.clone()),
            None,
        );
        attachment_button(ui, name, icon_for(name), texture.as_ref())
    }

    pub(crate) fn sent_button(&self, ui: &mut Ui, message: &Message, index: usize) -> Response {
        let file = &message.attachments[index];
        let name = &file.name;
        let image = file.media_type.starts_with("image/") || native_image(name);
        let texture = if image && self.host.is_some() {
            self.thumbnails.borrow_mut().get(
                ui,
                Key::Saved(message.id.clone(), index),
                name,
                || Source::Saved {
                    locator: AttachmentReadInput {
                        message_id: message.id.clone(),
                        index,
                    },
                    size: file.size,
                },
                self.host.as_ref(),
            )
        } else {
            None
        };
        let icon = if image { Icon::Image } else { icon_for(name) };
        attachment_button(ui, name, icon, texture.as_ref())
    }
}

fn attachment_button(
    ui: &mut Ui,
    name: &str,
    icon: Icon,
    texture: Option<&TextureHandle>,
) -> Response {
    match texture {
        Some(texture) => widgets::image_attachment_button(ui, texture, name),
        None => widgets::attachment_button(ui, icon, name),
    }
}

fn load(
    name: &str,
    source: Source,
    host: Option<Host>,
    cancelled: &mut oneshot::Receiver<()>,
) -> Option<ColorImage> {
    let bytes;
    let slice = match &source {
        Source::Draft(SelectedAttachment::PastedImage { png, .. }) => png.as_bytes(),
        Source::Draft(SelectedAttachment::File { path, .. }) => {
            let native = native_image(name);
            let (_, data) = read_file_if(path, MAX_FILE_BYTES, &|header| {
                native || image::guess_format(header).is_ok()
            })
            .ok()??;
            bytes = data;
            &bytes
        }
        Source::Saved { .. } => {
            bytes = read_source(source, host, cancelled).ok()?;
            &bytes
        }
    };
    if let Ok(format) = image::guess_format(slice)
        && let Ok((image, _)) = decode_image(slice, format, THUMBNAIL_SIDE)
    {
        return Some(image);
    }
    #[cfg(target_os = "macos")]
    if native_image(name) {
        return super::macos::thumbnail(name, slice, THUMBNAIL_SIDE, cancelled);
    }
    None
}
