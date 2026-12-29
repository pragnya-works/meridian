use crate::client::{ClientCommand, ClientUpdate};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, Color32, Context, CornerRadius, Frame, Key, Layout, Modifiers, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use meridian_core::domain::{Checkpoint, ThreadState};
use meridian_core::ids::{CheckpointId, RunId, ThreadId};
use meridian_core::orchestration::RewindFiles;
use meridian_core::revert::{FileChange, KeptFile, PlannedFile, RevertPreview};
use meridian_server::transport::ThreadRewindInput;

mod wording;

pub(crate) use wording::reason;
use wording::{confirmation, lost_connection, summary, title, warnings};

const WIDTH: f32 = 520.0;
const ROW: f32 = 32.0;
const VISIBLE_ROWS: f32 = 8.5;
const VISIBLE_KEPT_ROWS: f32 = 3.5;
const FEWEST_ROWS: f32 = 2.5;
const INSET: f32 = 12.0;
const NOTE: f32 = 28.0;

fn visible_rows(ui: &Ui, most: f32, rest: f32) -> f32 {
    let room = ui.ctx().content_rect().height() - rest;
    ((room / ROW - 0.5).floor() + 0.5).clamp(FEWEST_ROWS, most)
}

pub struct RevertDialog {
    thread_id: ThreadId,
    checkpoint_id: CheckpointId,
    rewind: Option<RunId>,
    expected: usize,
    review: Review,
}

enum Review {
    Loading,
    Ready {
        preview: RevertPreview,
        pending: bool,
        error: Option<String>,
    },
    Unavailable(String),
}

impl RevertDialog {
    pub(crate) fn open(checkpoint: &Checkpoint, commands: &mut Vec<ClientCommand>) -> Self {
        let dialog = Self {
            thread_id: checkpoint.thread_id.clone(),
            checkpoint_id: checkpoint.id.clone(),
            rewind: None,
            expected: checkpoint.files.len(),
            review: Review::Loading,
        };
        commands.push(dialog.load());
        dialog
    }

    pub(crate) fn open_for_rewind(
        checkpoint: &Checkpoint,
        run_id: &RunId,
        commands: &mut Vec<ClientCommand>,
    ) -> Self {
        Self {
            rewind: Some(run_id.clone()),
            ..Self::open(checkpoint, commands)
        }
    }

    fn confirmed(&self, preview: &RevertPreview) -> ClientCommand {
        let (thread_id, checkpoint_id) = (self.thread_id.clone(), self.checkpoint_id.clone());
        let plan = preview.plan.clone();
        match &self.rewind {
            None => ClientCommand::RevertFiles {
                thread_id,
                checkpoint_id,
                plan,
            },
            Some(run_id) => ClientCommand::RewindThread(ThreadRewindInput {
                thread_id,
                run_id: run_id.clone(),
                files: (!preview.files.is_empty()).then_some(RewindFiles {
                    checkpoint_id,
                    plan,
                }),
            }),
        }
    }

    fn requested(&mut self, result: &Result<(), String>) -> bool {
        let Review::Ready { pending, error, .. } = &mut self.review else {
            return true;
        };
        match result {
            Ok(()) => false,
            Err(message) => {
                *pending = false;
                *error = Some(message.clone());
                true
            }
        }
    }

    fn load(&self) -> ClientCommand {
        ClientCommand::PreviewRevert {
            thread_id: self.thread_id.clone(),
            checkpoint_id: self.checkpoint_id.clone(),
        }
    }

    pub(crate) fn apply(&mut self, update: &ClientUpdate) -> bool {
        match update {
            ClientUpdate::RevertPreview {
                checkpoint_id,
                result,
            } if *checkpoint_id == self.checkpoint_id => {
                self.review = match result {
                    Ok(preview) => Review::Ready {
                        preview: (**preview).clone(),
                        pending: false,
                        error: None,
                    },
                    Err(message) => Review::Unavailable(message.clone()),
                };
            }
            ClientUpdate::RevertRequested {
                checkpoint_id,
                result,
            } if *checkpoint_id == self.checkpoint_id && self.rewind.is_none() => {
                return self.requested(result);
            }
            ClientUpdate::ThreadRewound { thread_id, result }
                if *thread_id == self.thread_id && self.rewind.is_some() =>
            {
                return self.requested(result);
            }
            ClientUpdate::Disconnected => match &mut self.review {
                Review::Loading => {
                    self.review = Review::Unavailable("Connection lost.".to_owned());
                }
                Review::Ready { pending, error, .. } if *pending => {
                    *pending = false;
                    *error = Some(lost_connection(self.rewind.is_some()).to_owned());
                }
                _ => {}
            },
            _ => {}
        }
        true
    }

    pub(crate) fn show(
        &mut self,
        context: &Context,
        state: Option<&ThreadState>,
        connected: bool,
        outbox: &mut Vec<ClientCommand>,
    ) -> bool {
        let there = state.is_some_and(|state| {
            state
                .checkpoints
                .iter()
                .any(|checkpoint| checkpoint.id == self.checkpoint_id)
        });
        if !there {
            return false;
        }
        let pending = matches!(self.review, Review::Ready { pending: true, .. });
        let modal = widgets::dialog("revert-files").show(context, |ui| {
            ui.set_width(ui.ctx().content_rect().width().min(WIDTH) - 48.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(
                RichText::new(title(self.rewind.is_some()))
                    .font(theme::medium(17.0))
                    .color(theme::text_strong()),
            );
            ui.add_space(8.0);
            ScrollArea::vertical()
                .id_salt("revert-body")
                .auto_shrink([false, true])
                .max_height((ui.ctx().content_rect().height() - 156.0).max(ROW))
                .show(ui, |ui| self.body(ui));
            ui.add_space(20.0);
            self.buttons(ui, connected)
        });
        let answer = modal.inner;
        match answer {
            Some(Answer::Go) => {
                if let Review::Ready {
                    preview,
                    pending: false,
                    ..
                } = &self.review
                {
                    outbox.push(self.confirmed(preview));
                    if let Review::Ready { pending, error, .. } = &mut self.review {
                        *pending = true;
                        *error = None;
                    }
                }
            }
            Some(Answer::Retry) => {
                self.review = Review::Loading;
                outbox.push(self.load());
            }
            _ => {}
        }
        pending || !(answer == Some(Answer::Close) || modal.should_close())
    }

    fn body(&self, ui: &mut Ui) {
        match &self.review {
            Review::Loading => {
                paragraph(ui, "Comparing files…", theme::text_muted());
                ui.add_space(16.0);
                placeholder(ui, self.expected);
            }
            Review::Unavailable(message) => paragraph(ui, message, theme::text()),
            Review::Ready { preview, error, .. } => {
                let summary = summary(preview, self.rewind.is_some());
                paragraph(ui, &summary, theme::text_muted());
                let notes = warnings(preview);
                let noted = NOTE * notes.len() as f32;
                if !preview.files.is_empty() {
                    ui.add_space(16.0);
                    let kept = match preview.kept.len() {
                        0 => 0.0,
                        count => 40.0 + ROW * (count as f32).min(VISIBLE_KEPT_ROWS),
                    };
                    let rows = visible_rows(ui, VISIBLE_ROWS, 320.0 + kept + noted);
                    list(ui, "files", rows, preview.files.len(), |ui, index| {
                        planned_row(ui, &preview.files[index]);
                    });
                }
                if !preview.kept.is_empty() {
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new("Left as they are")
                            .font(theme::medium(12.0))
                            .color(theme::text_muted()),
                    );
                    ui.add_space(8.0);
                    let rows = visible_rows(ui, VISIBLE_KEPT_ROWS, 340.0 + noted);
                    list(ui, "kept", rows, preview.kept.len(), |ui, index| {
                        kept_row(ui, &preview.kept[index]);
                    });
                }
                for note in notes {
                    ui.add_space(8.0);
                    callout(ui, theme::warning(), &note);
                }
                if let Some(error) = error {
                    ui.add_space(12.0);
                    callout(ui, theme::danger(), error);
                }
            }
        }
    }

    fn buttons(&self, ui: &mut Ui, connected: bool) -> Option<Answer> {
        let row = vec2(ui.available_width(), widgets::BUTTON_HEIGHT);
        ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let mut answer = None;
            let rewinding = self.rewind.is_some();
            let (label, primary, enabled, can_close) = match &self.review {
                Review::Loading => (
                    confirmation(rewinding, None, false),
                    Some(Answer::Go),
                    false,
                    true,
                ),
                Review::Unavailable(_) => {
                    ("Try again".to_owned(), Some(Answer::Retry), connected, true)
                }
                Review::Ready { preview, .. } if preview.files.is_empty() && !rewinding => {
                    (String::new(), None, false, true)
                }
                Review::Ready {
                    preview, pending, ..
                } => {
                    let label = confirmation(rewinding, Some(preview.files.len()), *pending);
                    (label, Some(Answer::Go), connected && !pending, !pending)
                }
            };
            if let Some(primary) = primary {
                let clicked = ui
                    .add_enabled_ui(enabled, |ui| {
                        widgets::button(ui, ButtonKind::Primary, None, &label)
                    })
                    .inner
                    .clicked();
                let entered = enabled
                    && ui.memory(|memory| memory.focused().is_none())
                    && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
                if clicked || entered {
                    answer = Some(primary);
                }
            }
            let close = if primary.is_some() { "Cancel" } else { "Close" };
            if ui
                .add_enabled_ui(can_close, |ui| {
                    widgets::button(ui, ButtonKind::Secondary, None, close)
                })
                .inner
                .clicked()
            {
                answer = Some(Answer::Close);
            }
            answer
        })
        .inner
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Go,
    Retry,
    Close,
}

fn paragraph(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(egui::Label::new(RichText::new(text).font(theme::body(13.0)).color(color)).wrap());
}

fn callout(ui: &mut Ui, color: Color32, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (slot, _) = ui.allocate_exact_size(vec2(widgets::ICON_INLINE, 17.0), Sense::hover());
        let glyph = Rect::from_center_size(slot.center(), Vec2::splat(widgets::ICON_INLINE));
        widgets::paint_icon(ui, glyph, Icon::Alert, color);
        paragraph(ui, text, theme::text());
    });
}

fn panel() -> Frame {
    Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS))
}

fn list(ui: &mut Ui, id: &str, rows: f32, count: usize, mut row: impl FnMut(&mut Ui, usize)) {
    panel().show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.set_width(ui.available_width());
        ScrollArea::vertical()
            .id_salt(id)
            .max_height(ROW * rows)
            .auto_shrink([false, true])
            .show_rows(ui, ROW, count, |ui, visible| {
                for index in visible {
                    row(ui, index);
                }
            });
    });
}

fn placeholder(ui: &mut Ui, expected: usize) {
    panel().show(ui, |ui| {
        let most = visible_rows(ui, VISIBLE_ROWS, 320.0);
        let rows = (expected.max(1) as f32).min(most);
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), rows * ROW), Sense::hover());
        let painter = ui.painter().with_clip_rect(rect);
        for index in 0..rows.ceil() as usize {
            let center = rect.top() + (index as f32 + 0.5) * ROW;
            let width = [148.0, 196.0, 120.0, 172.0][index % 4];
            painter.rect_filled(
                Rect::from_min_size(pos2(rect.left() + INSET, center - 4.0), vec2(width, 8.0)),
                4.0,
                theme::surface_hover(),
            );
        }
    });
}

fn planned_row(ui: &mut Ui, file: &PlannedFile) {
    let (icon, color, change) = match file.change {
        FileChange::Restore => (Icon::Undo, theme::text_muted(), "Restore"),
        FileChange::Recreate => (Icon::Plus, theme::diff_add(), "Bring back"),
        FileChange::Delete => (Icon::Trash, theme::diff_del(), "Delete"),
    };
    let edited = file.edited.then_some("Edited since");
    file_row(ui, (icon, color), &file.path, theme::text(), change, edited);
}

fn kept_row(ui: &mut Ui, file: &KeptFile) {
    let icon = (Icon::File, theme::text_faint());
    file_row(
        ui,
        icon,
        &file.path,
        theme::text_muted(),
        reason(&file.reason),
        None,
    );
}

fn file_row(
    ui: &mut Ui,
    (icon, tint): (Icon, Color32),
    path: &str,
    color: Color32,
    trailing: &str,
    flag: Option<&str>,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    let label = match flag {
        Some(flag) => format!("{path}, {trailing}, {flag}"),
        None => format!("{path}, {trailing}"),
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
    let inner = rect.shrink2(vec2(INSET, 0.0));
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    widgets::paint_icon(
        ui,
        Rect::from_center_size(
            pos2(inner.left() + widgets::ICON_INLINE / 2.0, inner.center().y),
            Vec2::splat(widgets::ICON_INLINE),
        ),
        icon,
        tint,
    );
    let mut right = inner.right();
    let trailing_width = inner.width() * 0.5;
    for (text, color) in [
        (Some(trailing), theme::text_faint()),
        (flag, theme::warning()),
    ] {
        let Some(text) = text else { continue };
        let galley = widgets::single_line(ui, text, theme::body(12.0), color, trailing_width);
        right -= galley.size().x;
        painter.galley(
            pos2(right, inner.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        right -= INSET;
    }
    let left = inner.left() + widgets::ICON_INLINE + 8.0;
    let (folder, name) = path.split_at(path.rfind('/').map_or(0, |slash| slash + 1));
    let room = (right - left).max(0.0);
    let name = widgets::single_line(ui, name, theme::mono(12.0), color, room);
    let folder = clipped_folder(ui, folder, room - name.size().x);
    let y = |galley: &egui::Galley| inner.center().y - galley.size().y / 2.0;
    let after = left + folder.size().x;
    painter.galley(pos2(left, y(&folder)), folder, theme::text_faint());
    painter.galley(pos2(after, y(&name)), name, color);
    response.on_hover_text(path);
}

fn clipped_folder(ui: &Ui, folder: &str, width: f32) -> std::sync::Arc<egui::Galley> {
    let layout = |text: String| {
        ui.painter()
            .layout_no_wrap(text, theme::mono(12.0), theme::text_faint())
    };
    let whole = layout(folder.to_owned());
    if whole.size().x <= width || folder.is_empty() {
        return whole;
    }
    let mut rest = folder;
    while let Some(slash) = rest.find('/') {
        rest = &rest[slash + 1..];
        if rest.is_empty() {
            break;
        }
        let galley = layout(format!("…/{rest}"));
        if galley.size().x <= width {
            return galley;
        }
    }
    let ellipsis = layout("…/".to_owned());
    if ellipsis.size().x <= width {
        ellipsis
    } else {
        layout(String::new())
    }
}
