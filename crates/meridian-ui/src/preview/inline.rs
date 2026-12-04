use super::{
    Host, PreviewJobs, Source, decode_image, icon_for, native_image, read_source, tile_detail,
};
use crate::attachments::SelectedAttachment;
use crate::widgets::{self, Icon, TileArt};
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

#[derive(Clone)]
pub(crate) enum Thumbnail {
    Loading,
    Ready(TextureHandle),
    Unavailable,
}

impl Thumbnail {
    fn art(&self, icon: Icon) -> TileArt<'_> {
        match self {
            Self::Ready(texture) => TileArt::Thumbnail(texture),
            Self::Loading if icon == Icon::Image => TileArt::PendingImage,
            Self::Loading | Self::Unavailable => TileArt::Icon(icon),
        }
    }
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
    ) -> Thumbnail {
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
            let thumbnail = entry
                .1
                .clone()
                .map_or(Thumbnail::Unavailable, Thumbnail::Ready);
            self.recent.push_front(entry);
            return thumbnail;
        }
        let visible = ui.is_rect_visible(Rect::from_min_size(
            ui.next_widget_position(),
            vec2(widgets::CARD_MAX_WIDTH, widgets::ATTACHMENT_TILE),
        ));
        if visible && self.pending.is_none() {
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
        Thumbnail::Loading
    }
}

impl PreviewJobs {
    pub(crate) fn draft_tile(&self, ui: &mut Ui, file: &SelectedAttachment) -> Response {
        let name = file.name();
        let thumbnail = self.thumbnails.borrow_mut().get(
            ui,
            Key::Draft(file.selection()),
            name,
            || Source::Draft(file.clone()),
            None,
        );
        let detail = tile_detail(name, file.known_size());
        let id = ui.make_persistent_id(("draft-attachment", file.selection()));
        widgets::attachment_tile(ui, id, name, &detail, thumbnail.art(icon_for(name)))
    }

    pub(crate) fn sent_tile(&self, ui: &mut Ui, message: &Message, index: usize) -> Response {
        let (thumbnail, icon) = self.sent_thumbnail(ui, message, index);
        let file = &message.attachments[index];
        let detail = tile_detail(&file.name, Some(file.size));
        let id = ui.make_persistent_id(("sent-attachment", &message.id, index));
        widgets::attachment_tile(ui, id, &file.name, &detail, thumbnail.art(icon))
    }

    /// Width a sent message's tiles take once wrapped into a row `row`
    /// points wide, so its bubble can hug them.
    pub(crate) fn sent_row_width(&self, ui: &Ui, message: &Message, row: f32) -> f32 {
        widgets::wrapped_width(
            (0..message.attachments.len()).map(|index| {
                let (thumbnail, icon) = self.sent_thumbnail(ui, message, index);
                let file = &message.attachments[index];
                let detail = tile_detail(&file.name, Some(file.size));
                widgets::attachment_tile_width(ui, &file.name, &detail, &thumbnail.art(icon), row)
            }),
            row,
        )
    }

    fn sent_thumbnail(&self, ui: &Ui, message: &Message, index: usize) -> (Thumbnail, Icon) {
        let file = &message.attachments[index];
        let name = &file.name;
        let image = file.media_type.starts_with("image/") || native_image(name);
        let thumbnail = if image && self.host.is_some() {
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
            Thumbnail::Unavailable
        };
        let icon = if image { Icon::Image } else { icon_for(name) };
        (thumbnail, icon)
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
