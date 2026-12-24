mod steps;
#[cfg(test)]
mod tests;

use crate::theme;
use crate::widgets::{self, Icon};
use chrono::{DateTime, Utc};
use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};
use meridian_core::domain::{ThreadState, TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;
use steps::{progress_line, steps};

const HEADER_HEIGHT: f32 = 38.0;
const PROGRESS_HEIGHT: f32 = 2.0;
const ROW_HEIGHT: f32 = 30.0;
const ROW_INSET: f32 = 6.0;
const ROW_TEXT_INSET: f32 = 9.0;
const MARK: f32 = 15.0;
const LIST_VERTICAL_PADDING: f32 = 16.0;
const MAX_LIST_HEIGHT: f32 = ROW_HEIGHT * 5.0 + LIST_VERTICAL_PADDING;
const CARD_STROKE: f32 = 1.0;
const DOCK_GAP: f32 = 8.0;
const APPEAR_SECONDS: f32 = 0.36;
const COLLAPSE_SECONDS: f32 = 0.3;
const PROGRESS_SECONDS: f32 = 0.46;
const SPINNER_TURN_SECONDS: f32 = 1.05;
const COMPLETION_HOLD_MS: i64 = 1_200;
const COMPLETION_FADE_MS: i64 = 350;
const ANIMATION_FRAME: Duration = Duration::from_millis(33);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PlanEntry {
    content: String,
    status: EntryStatus,
}

#[derive(Clone)]
struct PlanProgress {
    id: TurnItemId,
    entries: Vec<PlanEntry>,
    done: usize,
    current: Option<usize>,
    completion_alpha: Option<f32>,
}

fn entries(item: &TurnItem) -> Vec<PlanEntry> {
    item.payload
        .as_ref()
        .and_then(|payload| payload.get("entries"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let content = entry.get("content").and_then(Value::as_str)?.trim();
            if content.is_empty() {
                return None;
            }
            let status = match entry.get("status").and_then(Value::as_str) {
                Some("completed") => EntryStatus::Completed,
                Some("in_progress") => EntryStatus::InProgress,
                _ => EntryStatus::Pending,
            };
            Some(PlanEntry {
                content: content.to_owned(),
                status,
            })
        })
        .collect()
}

fn progress(state: &ThreadState, now: DateTime<Utc>) -> Option<PlanProgress> {
    let active_run = state.active_run().map(|run| &run.id);
    let item = state
        .turn_items
        .iter()
        .filter(|item| item.kind == TurnItemKind::Plan && item.parent_item_id.is_none())
        .filter(|item| active_run.is_none_or(|run_id| item.run_id.as_ref() == Some(run_id)))
        .max_by_key(|item| item.ordinal)?;
    let entries = entries(item);
    if entries.is_empty() {
        return None;
    }
    let done = entries
        .iter()
        .filter(|entry| entry.status == EntryStatus::Completed)
        .count();
    let current = entries
        .iter()
        .position(|entry| entry.status == EntryStatus::InProgress)
        .or_else(|| {
            entries
                .iter()
                .position(|entry| entry.status == EntryStatus::Pending)
        });
    let complete = done == entries.len();
    let completion_alpha = if complete {
        if item.status != TurnItemStatus::Streaming {
            return None;
        }
        let age = now
            .signed_duration_since(item.updated_at)
            .num_milliseconds();
        if age >= COMPLETION_HOLD_MS + COMPLETION_FADE_MS {
            return None;
        }
        Some(if age <= COMPLETION_HOLD_MS {
            1.0
        } else {
            1.0 - (age - COMPLETION_HOLD_MS) as f32 / COMPLETION_FADE_MS as f32
        })
    } else {
        active_run?;
        None
    };
    Some(PlanProgress {
        id: item.id.clone(),
        entries,
        done,
        current,
        completion_alpha,
    })
}

pub fn visible_plan_id(state: &ThreadState, now: DateTime<Utc>) -> Option<TurnItemId> {
    progress(state, now).map(|plan| plan.id)
}

pub struct Dock {
    plan: PlanProgress,
    expanded: bool,
    presence: f32,
    openness: f32,
}

pub fn dock(
    ctx: &egui::Context,
    state: &ThreadState,
    now: DateTime<Utc>,
    collapsed: &HashSet<TurnItemId>,
) -> Option<Dock> {
    let live = progress(state, now);
    let thread = state.thread.as_ref().map(|thread| thread.id.as_str());
    let key = egui::Id::unique(("plan-dock", thread));
    let arrival = ctx.animate_bool_with_time_and_easing(
        key,
        live.is_some(),
        APPEAR_SECONDS,
        egui::emath::easing::cubic_out,
    );
    let plan = match live {
        Some(plan) => {
            ctx.data_mut(|data| data.insert_temp(key, plan.clone()));
            plan
        }
        None if arrival > 0.0 => ctx.data(|data| data.get_temp::<PlanProgress>(key))?,
        None => {
            ctx.data_mut(|data| data.remove::<PlanProgress>(key));
            return None;
        }
    };
    let expanded = !collapsed.contains(&plan.id);
    let openness = egui::emath::easing::cubic_in_out(ctx.animate_bool_with_time(
        egui::Id::unique(("plan-open", plan.id.as_str())),
        expanded,
        COLLAPSE_SECONDS,
    ));
    let departure = plan
        .completion_alpha
        .map_or(1.0, egui::emath::easing::cubic_in_out);
    if plan.completion_alpha.is_some() {
        ctx.request_repaint_after(ANIMATION_FRAME);
    }
    Some(Dock {
        plan,
        expanded,
        presence: arrival * departure,
        openness,
    })
}

impl Dock {
    fn list_height(&self) -> f32 {
        (self.plan.entries.len() as f32 * ROW_HEIGHT + LIST_VERTICAL_PADDING).min(MAX_LIST_HEIGHT)
    }

    fn card_height(&self) -> f32 {
        HEADER_HEIGHT + (PROGRESS_HEIGHT + self.list_height()) * self.openness + 2.0 * CARD_STROKE
    }

    pub fn height(&self) -> f32 {
        let height = (self.card_height() + DOCK_GAP) * self.presence;
        if height < 0.5 { 0.0 } else { height }
    }

    pub fn show(&self, ui: &mut Ui, collapsed: &mut HashSet<TurnItemId>) {
        let height = self.height();
        if height == 0.0 {
            return;
        }
        let width = ui.available_width();
        let (block, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        ui.add_space(-ui.spacing().item_spacing.y);
        let card = Rect::from_min_size(block.min, vec2(width, self.card_height()));
        let mut card_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("plan-dock", self.plan.id.as_str()))
                .max_rect(card)
                .layout(Layout::top_down(Align::Min)),
        );
        let clip = ui.clip_rect();
        card_ui.shrink_clip_rect(Rect::from_x_y_ranges(
            clip.x_range(),
            clip.top()..=block.bottom(),
        ));
        card_ui.multiply_opacity(self.presence);
        let clicked = frame()
            .show(&mut card_ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                let clicked = header(ui, self);
                progress_line(ui, self);
                steps(ui, self);
                clicked
            })
            .inner;
        if clicked && self.expanded {
            collapsed.insert(self.plan.id.clone());
        } else if clicked {
            collapsed.remove(&self.plan.id);
        }
    }
}

fn frame() -> Frame {
    Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(CARD_STROKE, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::ZERO)
        .shadow(egui::epaint::Shadow {
            offset: [0, 12],
            blur: 30,
            spread: 0,
            color: theme::shadow(72),
        })
}

fn ellipsized_line(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let full = widgets::single_line(ui, text, font.clone(), color, 10_000.0);
    if full.size().x <= width {
        return full;
    }
    let measure = |len: usize| {
        let mut candidate = meridian_core::text::prefix(text, len).to_owned();
        candidate.push('…');
        widgets::single_line(ui, &candidate, font.clone(), color, 10_000.0)
    };
    let mut low = 0;
    let mut high = text.chars().count();
    while low < high {
        let middle = (low + high).div_ceil(2);
        if measure(middle).size().x <= width {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    measure(low)
}

fn header(ui: &mut Ui, dock: &Dock) -> bool {
    let plan = &dock.plan;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, HEADER_HEIGHT), Sense::click());
    let total = plan.entries.len();
    let done_text = if plan.done == total {
        format!("{} of {total} done", plan.done)
    } else {
        format!("{} of {total}", plan.done)
    };
    let action = if dock.expanded { "Collapse" } else { "Expand" };
    let label = format!("{action} plan details, {} of {total} complete", plan.done);
    response
        .widget_info(|| WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label.clone()));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(
            rect.shrink(1.0),
            CornerRadius::same(theme::RADIUS_LG - 1),
            theme::surface_hover().gamma_multiply(0.32),
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            CornerRadius::same(theme::RADIUS_LG - 1),
            Stroke::new(1.0_f32, theme::accent()),
            StrokeKind::Inside,
        );
    }

    let center_y = rect.center().y;
    widgets::paint_icon(
        ui,
        Rect::from_center_size(pos2(rect.left() + 19.5, center_y), Vec2::splat(15.0)),
        Icon::List,
        theme::text_muted(),
    );
    let title = widgets::single_line(
        ui,
        "Plan",
        theme::semibold(13.0),
        theme::text_strong(),
        80.0,
    );
    let title_x = rect.left() + 36.0;
    ui.painter().galley(
        pos2(title_x, center_y - title.size().y / 2.0),
        title.clone(),
        theme::text_strong(),
    );

    let caret_rect = Rect::from_center_size(
        pos2(rect.right() - 20.0, center_y),
        Vec2::splat(widgets::ICON_INDICATOR),
    );
    let count = widgets::single_line(ui, &done_text, theme::mono(11.5), theme::text_faint(), 96.0);
    let count_right = caret_rect.left() - 8.0;
    let count_x = count_right - count.size().x;
    ui.painter().galley(
        pos2(count_x, center_y - count.size().y / 2.0),
        count,
        theme::text_faint(),
    );
    widgets::icon_image(Icon::ChevronDown)
        .tint(theme::text_faint())
        .rotate(std::f32::consts::PI * dock.openness, Vec2::splat(0.5))
        .paint_at(ui, caret_rect);

    let summary = 1.0 - dock.openness;
    if summary > 0.01 {
        let current = if plan.done == total {
            "All steps complete"
        } else {
            plan.current
                .and_then(|index| plan.entries.get(index))
                .map_or("", |entry| entry.content.as_str())
        };
        let text = format!("· {current}");
        let left = title_x + title.size().x + 8.0;
        let width = (count_x - 10.0 - left).max(0.0);
        let color = theme::text_muted().gamma_multiply(summary);
        let galley = ellipsized_line(ui, &text, theme::body(12.5), color, width);
        ui.painter()
            .galley(pos2(left, center_y - galley.size().y / 2.0), galley, color);
    }
    response.clicked()
}
