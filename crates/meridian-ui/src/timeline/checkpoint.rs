use super::TimelineContext;
use super::diff_view::{MAX_DIFF_LINES, diff_lines, file_heading};
use super::rail::caret;
use super::sheet::sheet;
use crate::client::ClientCommand;
use crate::diff::parse_unified;
use crate::revert::{self, RevertDialog};
use crate::widgets::{self, Icon};
use crate::{selection, theme};
use egui::{
    Align, Color32, CornerRadius, Frame, Id, Label, Layout, Margin, Response, RichText, Role,
    Sense, Stroke, Ui, UiBuilder, WidgetInfo, vec2,
};
use meridian_core::domain::{Checkpoint, CheckpointStatus, ThreadState};
use meridian_core::revert::{FileRevert, RevertStatus};

const HEADER: f32 = 40.0;
const INSET: f32 = 12.0;
const SHOWN_FILES: usize = 12;
const NAMED_FILES: usize = 4;

pub(super) fn diff_text(checkpoint: &Checkpoint) -> &str {
    checkpoint.diff.as_deref().unwrap_or_default().trim()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    InPlace,
    Running(RevertStatus),
    Reverted,
    RevertedEarlier,
}

fn standing(state: &ThreadState, checkpoint: &Checkpoint) -> Standing {
    let own = checkpoint.revert.as_ref().map(|revert| revert.status);
    match state.reverted_by(checkpoint) {
        Some(start) if start.id != checkpoint.id => Standing::RevertedEarlier,
        _ => match own {
            Some(status) if status.is_running() => Standing::Running(status),
            Some(RevertStatus::Reverted) => Standing::Reverted,
            _ => Standing::InPlace,
        },
    }
}

pub(super) fn show(
    ui: &mut Ui,
    state: &ThreadState,
    checkpoint: &Checkpoint,
    cx: &mut TimelineContext<'_>,
) {
    let id = format!("checkpoint:{}", checkpoint.id);
    let failed = checkpoint.status == CheckpointStatus::Failed;
    let open = cx.is_open(&id, false);
    sheet(ui, |ui| {
        if header(ui, state, checkpoint, open, cx).clicked() {
            cx.toggle(&id);
        }
        if let Some(revert) = &checkpoint.revert {
            notes(ui, checkpoint, revert);
        }
        if !open {
            return;
        }
        if failed {
            Frame::new()
                .inner_margin(Margin::symmetric(INSET as i8, 10))
                .show(ui, |ui| {
                    let error = checkpoint
                        .error
                        .as_deref()
                        .unwrap_or("Meridian could not capture file changes for this turn.");
                    selection::text(
                        ui,
                        Id::unique((&checkpoint.id, "error")),
                        RichText::new(error)
                            .font(theme::body(13.0))
                            .color(theme::danger()),
                    );
                });
            return;
        }
        files(ui, checkpoint);
        let diff = diff_text(checkpoint);
        if !diff.is_empty() {
            rule(ui);
            let key = Id::unique((&checkpoint.id, "diff"));
            diff_lines(ui, key, &parse_unified(diff), MAX_DIFF_LINES, None);
        }
    });
}

fn title(checkpoint: &Checkpoint) -> String {
    if checkpoint.status == CheckpointStatus::Failed {
        return "File changes unavailable".to_owned();
    }
    match checkpoint.files.len() {
        0 => "File changes".to_owned(),
        1 => "1 file changed".to_owned(),
        count => format!("{count} files changed"),
    }
}

fn header(
    ui: &mut Ui,
    state: &ThreadState,
    checkpoint: &Checkpoint,
    open: bool,
    cx: &mut TimelineContext<'_>,
) -> Response {
    let failed = checkpoint.status == CheckpointStatus::Failed;
    let standing = standing(state, checkpoint);
    let title = title(checkpoint);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEADER), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &title));
    let hovered = ui.rect_contains_pointer(rect);
    let hover = widgets::ease(ui, response.id.with("hover"), hovered);
    ui.painter().rect_filled(
        rect,
        theme::RADIUS_MD,
        Color32::TRANSPARENT.lerp_to_gamma(theme::raised(), hover),
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let gone = matches!(standing, Standing::Reverted | Standing::RevertedEarlier);
    let dim = |color: Color32| {
        if gone {
            color.gamma_multiply(0.45)
        } else {
            color
        }
    };
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(INSET, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (icon, color) = if failed {
                (Icon::Alert, theme::warning())
            } else {
                (Icon::Pencil, theme::text_muted())
            };
            widgets::icon(ui, icon, widgets::ICON_INLINE, dim(color));
            let color = if gone {
                theme::text_faint()
            } else {
                theme::text_strong()
            };
            ui.label(RichText::new(&title).font(theme::medium(13.0)).color(color));
            let (added, removed) = (checkpoint.added_lines(), checkpoint.removed_lines());
            if !failed && (added > 0 || removed > 0) {
                for (count, color) in [
                    (format!("+{added}"), theme::diff_add()),
                    (format!("−{removed}"), theme::diff_del()),
                ] {
                    ui.label(
                        RichText::new(count)
                            .font(theme::mono(12.0))
                            .color(dim(color)),
                    );
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::icon(
                    ui,
                    caret(open),
                    widgets::ICON_INDICATOR,
                    theme::text_faint(),
                );
                actions(ui, state, checkpoint, standing, cx);
            });
        },
    );
    response
}

fn actions(
    ui: &mut Ui,
    state: &ThreadState,
    checkpoint: &Checkpoint,
    standing: Standing,
    cx: &mut TimelineContext<'_>,
) {
    let archived = state
        .thread
        .as_ref()
        .is_none_or(|thread| thread.archived_at.is_some());
    let blocked = if state.is_reverting() {
        Some("Files are being reverted")
    } else if state.active_run().is_some() {
        Some("Wait for the agent to finish")
    } else {
        None
    };
    let is_theirs = || state.is_inherited(&checkpoint.run_id);
    match standing {
        Standing::Running(status) => {
            let text = match status {
                RevertStatus::Undoing => "Undoing…",
                _ => "Reverting…",
            };
            quiet(ui, text);
            widgets::spinner(ui, widgets::ICON_INDICATOR, theme::text_faint());
        }
        Standing::RevertedEarlier => {
            quiet(ui, "Reverted").on_hover_text(if is_theirs() {
                "Taken back together with an earlier turn, in the original thread"
            } else {
                "Taken back together with an earlier turn"
            });
        }
        Standing::Reverted => {
            let theirs = is_theirs();
            if !archived && !theirs && action(ui, "Undo", blocked).clicked() {
                cx.commands.push(ClientCommand::UndoRevert {
                    thread_id: checkpoint.thread_id.clone(),
                    checkpoint_id: checkpoint.id.clone(),
                });
            }
            let note = quiet(ui, "Reverted");
            if theirs {
                note.on_hover_text("Reverted in the original thread");
            }
        }
        Standing::InPlace => {
            if !archived && checkpoint.can_revert() && action(ui, "Revert", blocked).clicked() {
                *cx.revert = Some(RevertDialog::open(checkpoint, cx.commands));
            }
        }
    }
}

fn quiet(ui: &mut Ui, text: &str) -> Response {
    ui.label(
        RichText::new(text)
            .font(theme::body(12.5))
            .color(theme::text_faint()),
    )
}

fn action(ui: &mut Ui, label: &str, blocked: Option<&str>) -> Response {
    const HEIGHT: f32 = 24.0;
    const PADDING: f32 = 8.0;
    ui.add_enabled_ui(blocked.is_none(), |ui| {
        let galley = ui.painter().layout_no_wrap(
            label.to_owned(),
            theme::medium(12.5),
            Color32::PLACEHOLDER,
        );
        let size = vec2((galley.size().x + 2.0 * PADDING).ceil(), HEIGHT);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
        let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
        let radius = CornerRadius::same(theme::RADIUS_SM);
        ui.painter().rect_filled(
            rect,
            radius,
            Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
        );
        if response.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let color = theme::text_muted().lerp_to_gamma(theme::text_strong(), hover);
        let at = rect.center() - galley.size() / 2.0;
        ui.painter().galley(at, galley, color);
        response
    })
    .inner
    .on_disabled_hover_text(blocked.unwrap_or_default())
}

fn rule(ui: &Ui) {
    let rect = ui.available_rect_before_wrap();
    ui.painter().hline(
        rect.x_range(),
        rect.top() + 0.5,
        Stroke::new(1.0, theme::border()),
    );
}

fn files(ui: &mut Ui, checkpoint: &Checkpoint) {
    if checkpoint.files.is_empty() {
        return;
    }
    ui.add_space(4.0);
    for file in checkpoint.files.iter().take(SHOWN_FILES) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
        file_heading(
            ui,
            rect.shrink2(vec2(INSET, 0.0)),
            &file.path,
            file.added_lines as usize,
            file.removed_lines as usize,
        );
    }
    if let Some(more) = checkpoint.files.len().checked_sub(SHOWN_FILES + 1) {
        let more = more + 1;
        ui.horizontal(|ui| {
            ui.add_space(INSET + widgets::ICON_INLINE + 8.0);
            let files = if more == 1 { "file" } else { "files" };
            ui.label(
                RichText::new(format!("{more} more {files}"))
                    .font(theme::body(12.0))
                    .color(theme::text_faint()),
            );
        });
    }
    ui.add_space(4.0);
}

fn notes(ui: &mut Ui, checkpoint: &Checkpoint, revert: &FileRevert) {
    if revert.status.is_running() {
        return;
    }
    if let Some(error) = &revert.error {
        let what = if revert.status == RevertStatus::Reverted {
            "Couldn’t undo the revert."
        } else {
            "Couldn’t revert."
        };
        note(
            ui,
            Id::unique((&checkpoint.id, "revert-error")),
            theme::danger(),
            &format!("{what} {error}"),
            &[],
        );
    }
    if !revert.kept.is_empty() && revert.status != RevertStatus::Failed {
        let text = match revert.kept.len() {
            1 => "1 file was left as it is".to_owned(),
            count => format!("{count} files were left as they are"),
        };
        let mut lines = revert
            .kept
            .iter()
            .take(NAMED_FILES)
            .map(|file| (file.path.clone(), revert::reason(&file.reason).to_owned()))
            .collect::<Vec<_>>();
        if revert.kept.len() > NAMED_FILES {
            let more = revert.kept.len() - NAMED_FILES;
            lines.push((format!("and {more} more"), String::new()));
        }
        note(
            ui,
            Id::unique((&checkpoint.id, "revert-kept")),
            theme::warning(),
            &text,
            &lines,
        );
    }
}

fn note(ui: &mut Ui, id: Id, color: Color32, text: &str, lines: &[(String, String)]) {
    rule(ui);
    Frame::new()
        .inner_margin(Margin::symmetric(INSET as i8, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (slot, _) =
                    ui.allocate_exact_size(vec2(widgets::ICON_INLINE, 18.0), Sense::hover());
                let glyph =
                    egui::Rect::from_center_size(slot.center(), egui::Vec2::splat(slot.width()));
                widgets::paint_icon(ui, glyph, Icon::Alert, color);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.spacing_mut().interact_size.y = 0.0;
                    selection::text(
                        ui,
                        id,
                        RichText::new(text)
                            .font(theme::body(13.0))
                            .color(theme::text()),
                    );
                    for (path, reason) in lines {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let reason_width = ui
                                .painter()
                                .layout_no_wrap(
                                    reason.clone(),
                                    theme::body(12.0),
                                    theme::text_faint(),
                                )
                                .size()
                                .x;
                            let width = (ui.available_width() - reason_width - 8.0).max(80.0);
                            ui.scope(|ui| {
                                ui.set_max_width(width);
                                ui.add(
                                    Label::new(
                                        RichText::new(path)
                                            .font(theme::mono(12.0))
                                            .color(theme::text_muted()),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(path);
                            });
                            ui.label(
                                RichText::new(reason)
                                    .font(theme::body(12.0))
                                    .color(theme::text_faint()),
                            );
                        });
                    }
                });
            });
        });
}
