use super::TimelineContext;
use super::messages::reveal;
use super::rail::row_content;
use super::tool_details::Action;
use crate::diff::{FileDiff, diff_stats};
use crate::file_inspector::FileSelection;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{Align, Color32, Layout, Rect, RichText, Role, Sense, Ui, Vec2, WidgetInfo, pos2, vec2};
use meridian_core::domain::{TurnItem, TurnItemStatus};
use serde_json::Value;
use std::sync::Arc;

const BUTTON: f32 = 24.0;

fn duration(ui: &Ui, payload: &Value) -> Option<Arc<egui::Galley>> {
    let millis = payload["durationMs"].as_i64()?;
    let label = widgets::duration_label(millis);
    let color = theme::text_faint();
    Some(ui.painter().layout_no_wrap(label, theme::mono(11.5), color))
}

fn status(item: &TurnItem, payload: &Value) -> Option<(String, Color32)> {
    let exit = payload["exitCode"].as_i64().filter(|code| *code != 0);
    if let Some(code) = exit.filter(|_| item.status != TurnItemStatus::Cancelled) {
        return Some((format!("Exit {code}"), theme::danger()));
    }
    let (label, color) = match item.status {
        TurnItemStatus::Pending => ("Queued", theme::text_faint()),
        TurnItemStatus::Failed => ("Failed", theme::danger()),
        TurnItemStatus::Cancelled => ("Skipped", theme::text_faint()),
        TurnItemStatus::Streaming | TurnItemStatus::Completed => return None,
    };
    Some((label.to_owned(), color))
}

pub(super) struct Facts {
    pub taken: Rect,
    slot: Rect,
}

pub(super) fn facts(
    ui: &mut Ui,
    row: Rect,
    item: &TurnItem,
    payload: &Value,
    diff: Option<&FileDiff>,
    acts: bool,
) -> Facts {
    let mut slot = Rect::from_min_max(row.right_top(), row.right_bottom());
    let taken = row_content(ui, row, Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let time = duration(ui, payload);
        let width = time.as_ref().map_or(0.0, |time| time.size().x);
        let width = if acts { width.max(BUTTON) } else { width };
        if width > 0.0 {
            let response;
            (slot, response) = ui.allocate_exact_size(vec2(width, BUTTON), Sense::hover());
            if let Some(time) = time {
                response.widget_info(|| WidgetInfo::labeled(Role::Label, true, time.text()));
            }
        }
        if let Some((label, color)) = status(item, payload) {
            ui.label(RichText::new(label).font(theme::medium(12.0)).color(color));
        }
        if let Some(diff) = diff {
            let (added, removed) = diff_stats(std::slice::from_ref(diff));
            for (count, sign, color) in [
                (removed, "−", theme::diff_del()),
                (added, "+", theme::diff_add()),
            ] {
                if count > 0 {
                    let text = RichText::new(format!("{sign}{count}"));
                    ui.label(text.font(theme::mono(11.5)).color(color));
                }
            }
        }
    });
    Facts { taken, slot }
}

impl Facts {
    pub(super) fn finish(
        self,
        ui: &mut Ui,
        area: Rect,
        item: &TurnItem,
        payload: &Value,
        action: Option<Action<'_>>,
        cx: &mut TimelineContext<'_>,
    ) {
        let mut shown = false;
        if let Some(action) = action {
            let center = pos2(self.slot.right() - BUTTON / 2.0, self.slot.center().y);
            let button = Rect::from_center_size(center, Vec2::splat(BUTTON));
            ui.push_id((&item.id, "action"), |ui| {
                row_content(ui, button, Layout::top_down(Align::Min), |ui| {
                    let always = matches!(action, Action::Diff(_));
                    shown = reveal(ui, area, item, always);
                    match action {
                        Action::Copy(text, label) => {
                            let id = ui.make_persistent_id((&item.id, "copied"));
                            widgets::copy_button(ui, id, BUTTON, text, label, "Copied");
                        }
                        Action::Diff(path) => {
                            let label = format!("View diff: {path}");
                            if widgets::icon_button(ui, Icon::Sidebar, BUTTON, &label).clicked() {
                                *cx.file_selection =
                                    Some(FileSelection::diff(path, item.id.as_str()));
                            }
                        }
                    }
                });
            });
        }
        if !shown && let Some(time) = duration(ui, payload) {
            let at = self.slot.right_center() - vec2(time.size().x, time.size().y / 2.0);
            ui.painter().galley(at, time, theme::text_faint());
        }
    }
}
