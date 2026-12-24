//! Live plan progress pinned beside the composer.

use crate::theme;
use crate::widgets::{self, Icon};
use chrono::{DateTime, Utc};
use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use meridian_core::domain::{ThreadState, TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

const HEADER_HEIGHT: f32 = 38.0;
const PROGRESS_HEIGHT: f32 = 2.0;
const ROW_HEIGHT: f32 = 30.0;
const ROW_INSET: f32 = 6.0;
const ROW_TEXT_INSET: f32 = 9.0;
const MARK: f32 = 15.0;
const LIST_VERTICAL_PADDING: f32 = 16.0;
const MAX_LIST_HEIGHT: f32 = ROW_HEIGHT * 5.0 + LIST_VERTICAL_PADDING;
const CARD_STROKE: f32 = 1.0;
/// Space between the card and the composer; it grows with the card.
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
    let item = if let Some(run_id) = active_run {
        state
            .turn_items
            .iter()
            .filter(|item| item.kind == TurnItemKind::Plan && item.run_id.as_ref() == Some(run_id))
            .max_by_key(|item| item.ordinal)
    } else {
        state
            .turn_items
            .iter()
            .filter(|item| item.kind == TurnItemKind::Plan)
            .max_by_key(|item| item.ordinal)
    }?;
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
        // Ending the run stamps every streaming item again. That is not new
        // progress, so it must not pin a plan that already said goodbye.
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
        // A stopped or failed run leaves the plan in the transcript instead of
        // keeping a frozen checklist pinned beside the composer forever.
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

/// The plan currently pinned below, so the transcript can keep one copy of it.
pub fn visible_plan_id(state: &ThreadState, now: DateTime<Utc>) -> Option<TurnItemId> {
    progress(state, now).map(|plan| plan.id)
}

/// The pinned plan for one frame, with its eased motion already sampled so
/// the composer panel can be sized before it is drawn.
pub struct Dock {
    plan: PlanProgress,
    expanded: bool,
    /// 0 while the dock is absent, 1 once it has fully arrived.
    presence: f32,
    /// 0 when only the header shows, 1 when every step is revealed.
    openness: f32,
}

/// Samples the dock's motion for this frame. Call it every frame, including
/// frames without a plan, so a plan that arrives later glides in.
pub fn dock(
    ctx: &egui::Context,
    state: &ThreadState,
    now: DateTime<Utc>,
    collapsed: &HashSet<TurnItemId>,
) -> Option<Dock> {
    let live = progress(state, now);
    let thread = state.thread.as_ref().map(|thread| thread.id.as_str());
    // Keyed by thread rather than plan, so a revised plan replaces the old
    // one in place and opening a thread shows its plan without replaying.
    let key = egui::Id::unique(("plan-dock", thread));
    let arrival = ctx.animate_bool_with_time_and_easing(
        key,
        live.is_some(),
        APPEAR_SECONDS,
        egui::emath::easing::cubic_out,
    );
    // A plan that stops being pinned glides out from its last frame instead
    // of vanishing and dropping the composer.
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
    // Linear time eased symmetrically, so reversing mid-way never jumps.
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

    /// The vertical space the dock takes above the composer this frame.
    pub fn height(&self) -> f32 {
        let height = (self.card_height() + DOCK_GAP) * self.presence;
        // Below half a point nothing is drawn, so nothing is reserved either.
        if height < 0.5 { 0.0 } else { height }
    }

    pub fn show(&self, ui: &mut Ui, collapsed: &mut HashSet<TurnItemId>) {
        let height = self.height();
        if height == 0.0 {
            return;
        }
        let width = ui.available_width();
        let (block, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        // The gap below the card is part of the block, so the dock adds
        // exactly `height` and the composer follows it without a jump.
        ui.add_space(-ui.spacing().item_spacing.y);
        let card = Rect::from_min_size(block.min, vec2(width, self.card_height()));
        let mut card_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("plan-dock", self.plan.id.as_str()))
                .max_rect(card)
                .layout(Layout::top_down(Align::Min)),
        );
        // The card rises out from behind the composer: it is cut at the
        // block's bottom edge but its shadow stays free on the other sides.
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

    // The current step stands in for the list while it is folded away.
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

fn progress_line(ui: &mut Ui, dock: &Dock) {
    let plan = &dock.plan;
    let width = ui.available_width();
    // The track divides the header from the list, so it folds away with the
    // list instead of resting on the card's bottom edge.
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, PROGRESS_HEIGHT * dock.openness), Sense::hover());
    let label = format!(
        "{} of {} plan steps complete",
        plan.done,
        plan.entries.len()
    );
    response.widget_info(|| {
        WidgetInfo::labeled(
            egui::Role::ProgressIndicator,
            ui.is_enabled(),
            label.clone(),
        )
    });
    if dock.openness < 0.01 {
        return;
    }
    let fade = dock.openness;
    ui.painter()
        .rect_filled(rect, 0.0, theme::border().gamma_multiply(fade));
    let target = plan.done as f32 / plan.entries.len() as f32;
    let fraction = ui.ctx().animate_value_with_time(
        egui::Id::unique(("plan-progress", plan.id.as_str())),
        target,
        PROGRESS_SECONDS,
    );
    let fill = Rect::from_min_size(rect.min, vec2(rect.width() * fraction, rect.height()));
    if fill.width() > 0.5 {
        let mut mesh = egui::Mesh::default();
        let start = theme::text_strong().gamma_multiply(0.82 * fade);
        let end = theme::accent_strong().gamma_multiply(0.92 * fade);
        mesh.colored_vertex(fill.left_top(), start);
        mesh.colored_vertex(fill.right_top(), end);
        mesh.colored_vertex(fill.right_bottom(), end);
        mesh.colored_vertex(fill.left_bottom(), start);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(egui::Shape::mesh(mesh));
    }
}

fn steps(ui: &mut Ui, dock: &Dock) {
    let width = ui.available_width();
    let full_height = dock.list_height();
    let height = full_height * dock.openness;
    if height < 0.5 {
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    // The list keeps its full layout and is revealed through the growing
    // rect, so rows never reflow or pop in while it opens.
    let mut list = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("plan-steps")
            .max_rect(Rect::from_min_size(rect.min, vec2(width, full_height)))
            .layout(Layout::top_down(Align::Min)),
    );
    list.shrink_clip_rect(rect);
    list.multiply_opacity(dock.openness);
    egui::ScrollArea::vertical()
        .id_salt(("plan-steps", dock.plan.id.as_str()))
        .max_height(full_height)
        .min_scrolled_height(full_height)
        .auto_shrink([false, true])
        .show(&mut list, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(8.0);
            for entry in &dock.plan.entries {
                step(ui, entry);
            }
            ui.add_space(8.0);
        });
}

fn step(ui: &mut Ui, entry: &PlanEntry) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
    response.widget_info(|| {
        WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), entry.content.clone())
    });
    let row = rect.shrink2(vec2(ROW_INSET, 0.0));
    if !ui.is_rect_visible(row) {
        return;
    }
    let current = entry.status == EntryStatus::InProgress;
    if current {
        ui.painter()
            .rect_filled(row, CornerRadius::same(theme::RADIUS), theme::accent_wash());
        ui.painter().rect_filled(
            Rect::from_min_size(
                row.left_top() + vec2(0.0, 7.0),
                vec2(2.0, ROW_HEIGHT - 14.0),
            ),
            CornerRadius::same(2),
            theme::accent(),
        );
    }
    let mark_center = pos2(row.left() + ROW_TEXT_INSET + MARK / 2.0, row.center().y);
    match entry.status {
        EntryStatus::Completed => {
            ui.painter()
                .circle_filled(mark_center, MARK / 2.0 - 0.5, theme::text_faint());
            widgets::paint_icon(
                ui,
                Rect::from_center_size(mark_center, Vec2::splat(10.0)),
                Icon::Check,
                theme::surface(),
            );
        }
        EntryStatus::InProgress => paint_loader(ui, mark_center),
        EntryStatus::Pending => {
            ui.painter().circle_stroke(
                mark_center,
                MARK / 2.0 - 1.0,
                Stroke::new(1.25_f32, theme::border_strong()),
            );
        }
    }

    let font = theme::body(13.0);
    let color = match entry.status {
        EntryStatus::Completed => theme::text_faint(),
        EntryStatus::InProgress => theme::text_strong(),
        EntryStatus::Pending => theme::text_muted(),
    };
    let text_x = row.left() + ROW_TEXT_INSET + MARK + 10.0;
    let max_width = (row.right() - ROW_TEXT_INSET - text_x).max(0.0);
    let galley = ellipsized_line(ui, &entry.content, font, color, max_width);
    let text_y = row.center().y - galley.size().y / 2.0;
    ui.painter()
        .galley(pos2(text_x, text_y), galley.clone(), color);
    if entry.status == EntryStatus::Completed {
        let y = row.center().y + 0.5;
        ui.painter().line_segment(
            [pos2(text_x, y), pos2(text_x + galley.size().x, y)],
            Stroke::new(1.0_f32, theme::text_faint().gamma_multiply(0.62)),
        );
    }
}

fn paint_loader(ui: &Ui, center: Pos2) {
    let radius = 6.25;
    let stroke_width = 1.45;
    ui.painter().circle_stroke(
        center,
        radius,
        Stroke::new(stroke_width, theme::border_strong().gamma_multiply(0.75)),
    );
    let time = ui.input(|input| input.time) as f32;
    let start = time * std::f32::consts::TAU / SPINNER_TURN_SECONDS;
    let sweep = std::f32::consts::TAU * 0.675;
    let points = (0..=28)
        .map(|step| {
            let angle = start + sweep * step as f32 / 28.0;
            center + radius * vec2(angle.cos(), angle.sin())
        })
        .collect::<Vec<_>>();
    ui.painter().add(Shape::line(
        points.clone(),
        Stroke::new(stroke_width, theme::accent()),
    ));
    if let (Some(first), Some(last)) = (points.first(), points.last()) {
        ui.painter()
            .circle_filled(*first, stroke_width / 2.0, theme::accent());
        ui.painter()
            .circle_filled(*last, stroke_width / 2.0, theme::accent());
    }
    ui.ctx().request_repaint_after(ANIMATION_FRAME);
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use meridian_core::domain::{Run, RunStatus, TurnItemStatus};
    use meridian_core::ids::{RunId, ThreadId, TurnItemId};
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
    }

    fn run(status: RunStatus) -> Run {
        Run {
            id: RunId::new(),
            thread_id: ThreadId::new(),
            ordinal: 1,
            status,
            trigger_message_id: None,
            root_node_id: None,
            created_at: now(),
            started_at: Some(now()),
            completed_at: None,
            error: None,
            metadata: Default::default(),
        }
    }

    fn plan_item(run: &Run, statuses: &[&str], updated_at: DateTime<Utc>) -> TurnItem {
        TurnItem {
            id: TurnItemId::new(),
            thread_id: run.thread_id.clone(),
            run_id: Some(run.id.clone()),
            parent_item_id: None,
            ordinal: 1,
            kind: TurnItemKind::Plan,
            status: TurnItemStatus::Streaming,
            title: None,
            text: None,
            payload: Some(
                json!({"entries": statuses.iter().enumerate().map(|(index, status)| json!({"content": format!("Step {}", index + 1), "status": status})).collect::<Vec<_>>()}),
            ),
            created_at: now(),
            updated_at,
        }
    }

    #[test]
    fn the_active_run_selects_its_newest_plan() {
        let active = run(RunStatus::Running);
        let mut older = run(RunStatus::Completed);
        older.thread_id = active.thread_id.clone();
        older.ordinal = 0;
        let mut superseded = plan_item(&active, &["completed", "in_progress"], now());
        let mut latest = plan_item(&active, &["completed", "in_progress", "pending"], now());
        superseded.ordinal = 1;
        latest.ordinal = 2;
        let latest_id = latest.id.clone();
        let state = ThreadState {
            runs: vec![active.clone(), older.clone()],
            turn_items: vec![
                plan_item(&older, &["in_progress", "pending"], now()),
                superseded,
                latest,
            ],
            ..ThreadState::default()
        };
        let plan = progress(&state, now()).unwrap();
        assert_eq!(plan.id, latest_id);
        assert_eq!(plan.done, 1);
        assert_eq!(plan.current, Some(1));
    }

    #[test]
    fn an_incomplete_plan_without_an_active_run_is_not_pinned() {
        let mut active = run(RunStatus::Running);
        active.status = RunStatus::Cancelled;
        let state = ThreadState {
            runs: vec![active.clone()],
            turn_items: vec![plan_item(&active, &["completed", "in_progress"], now())],
            ..ThreadState::default()
        };
        assert!(progress(&state, now()).is_none());
    }

    #[test]
    fn ending_the_run_does_not_pin_a_finished_plan_again() {
        let mut ended = run(RunStatus::Running);
        ended.status = RunStatus::Completed;
        let mut item = plan_item(&ended, &["completed", "completed"], now());
        item.status = TurnItemStatus::Completed;
        let state = ThreadState {
            runs: vec![ended],
            turn_items: vec![item],
            ..ThreadState::default()
        };
        assert!(progress(&state, now()).is_none());
    }

    #[test]
    fn a_complete_plan_fades_then_leaves() {
        let active = run(RunStatus::Running);
        let completed_at = now() - chrono::TimeDelta::milliseconds(1_000);
        let state = ThreadState {
            runs: vec![active.clone()],
            turn_items: vec![plan_item(
                &active,
                &["completed", "completed"],
                completed_at,
            )],
            ..ThreadState::default()
        };
        assert_eq!(progress(&state, now()).unwrap().completion_alpha, Some(1.0));
        let fading = now() + chrono::TimeDelta::milliseconds(300);
        assert!(progress(&state, fading).unwrap().completion_alpha.unwrap() < 1.0);
        let gone = now() + chrono::TimeDelta::milliseconds(600);
        assert!(progress(&state, gone).is_none());
    }
}
