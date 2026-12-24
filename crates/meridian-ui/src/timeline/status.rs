use super::rail::{RAIL_TEXT, rail_row, row_content};
use super::tool_call::first_baseline;
use super::{card, header};
use crate::widgets::{self, Icon, PixelLoader};
use crate::{selection, theme};
use chrono::{DateTime, Utc};
use egui::{Align, Id, Layout, Rect, RichText, Sense, Stroke, Ui, Vec2, pos2, vec2};
use meridian_core::domain::{ProviderRequestKind, Run, RunStatus, TurnItem};
use serde_json::Value;

pub(super) fn plan(ui: &mut Ui, item: &TurnItem) {
    let payload = item.payload.as_ref().unwrap_or(&Value::Null);
    let entries = payload
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    card(ui, theme::border(), |ui| {
        let done = entries
            .iter()
            .filter(|entry| entry.get("status").and_then(Value::as_str) == Some("completed"))
            .count();
        ui.horizontal(|ui| {
            header(ui, Icon::List, theme::text_muted(), "Plan");
            if !entries.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{done} of {}", entries.len()))
                            .font(theme::mono(11.5))
                            .color(theme::text_faint()),
                    );
                });
            }
        });
        if let Some(explanation) = payload.get("explanation").and_then(Value::as_str) {
            selection::text(
                ui,
                Id::unique((&item.id, "explanation")),
                RichText::new(explanation)
                    .font(theme::body(13.0))
                    .color(theme::text_muted()),
            );
        }
        ui.add_space(4.0);
        if entries.is_empty() {
            selection::text(
                ui,
                Id::unique((&item.id, "plan")),
                item.text.as_deref().unwrap_or(""),
            );
        }
        ui.spacing_mut().item_spacing.y = 6.0;
        for (index, entry) in entries.iter().enumerate() {
            let content = entry.get("content").and_then(Value::as_str).unwrap_or("");
            let status = entry
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending");
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (rect, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
                let center = rect.center();
                match status {
                    "completed" => {
                        ui.painter().circle_filled(center, 7.0, theme::text_faint());
                        widgets::paint_icon(
                            ui,
                            Rect::from_center_size(center, Vec2::splat(10.0)),
                            Icon::Check,
                            theme::surface(),
                        );
                    }
                    "in_progress" => {
                        ui.painter().circle_stroke(
                            center,
                            6.5,
                            Stroke::new(1.5_f32, theme::accent()),
                        );
                        ui.painter().circle_filled(center, 2.5, theme::accent());
                    }
                    _ => {
                        ui.painter().circle_stroke(
                            center,
                            6.5,
                            Stroke::new(1.25_f32, theme::border_strong()),
                        );
                    }
                }
                let text = RichText::new(content).font(theme::body(13.5));
                let text = match status {
                    "completed" => text.color(theme::text_faint()).strikethrough(),
                    "in_progress" => text.color(theme::text_strong()),
                    _ => text.color(theme::text_muted()),
                };
                selection::text(ui, Id::unique((&item.id, "step", index)), text);
            });
        }
    });
}

pub(super) fn show_outcome(ui: &mut Ui, run: &Run) {
    let (color, text) = match run.status {
        RunStatus::Failed => (
            theme::danger(),
            run.error.as_deref().map_or_else(
                || "Run failed".to_owned(),
                |error| format!("Run failed: {error}"),
            ),
        ),
        RunStatus::Interrupted => (
            theme::text_faint(),
            run.error.as_deref().unwrap_or("Stopped").to_owned(),
        ),
        _ => (theme::text_faint(), "Cancelled".to_owned()),
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let icon = if run.status == RunStatus::Failed {
            Icon::Alert
        } else {
            Icon::Stop
        };
        widgets::icon(ui, icon, widgets::ICON_INLINE, color);
        selection::text(
            ui,
            Id::unique((&run.id, "outcome")),
            RichText::new(text).font(theme::body(12.5)).color(color),
        );
    });
}

pub(super) fn show_working(
    ui: &mut Ui,
    run: &Run,
    waiting: Option<&ProviderRequestKind>,
    has_activity: bool,
    now: DateTime<Utc>,
    motion: theme::Motion,
) -> Rect {
    let elapsed = (now - run.created_at).num_milliseconds();
    let (rect, node, _) = rail_row(ui, Sense::hover());
    row_content(
        ui,
        Rect::from_min_max(pos2(rect.left() + RAIL_TEXT, rect.top()), rect.max),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let font = theme::medium(13.0);
            let (text, lead) = if let Some(kind) = waiting {
                let (text, color) = if *kind == ProviderRequestKind::UserInput {
                    ("Waiting for your answer", theme::text_muted())
                } else {
                    ("Waiting for your approval", theme::warning())
                };
                let dot = ui.painter();
                dot.circle_filled(node.center(), 3.5, color);
                let lead = ui.label(RichText::new(text).font(font.clone()).color(color));
                (text, lead.rect)
            } else {
                let clock = widgets::live_clock(ui, egui::Id::unique(("working", &run.id)), motion);
                widgets::paint_pixel_loader(
                    ui,
                    node.center(),
                    PixelLoader::Drive,
                    theme::text_strong(),
                    clock,
                );
                let label = match run.status {
                    RunStatus::Interrupting => "Stopping",
                    RunStatus::Queued => "Waiting to start",
                    RunStatus::Steering => "Delivering follow-up",
                    _ if run.started_at.is_none() => "Starting agent",
                    _ if !has_activity => "Waiting for agent response",
                    _ => "Working",
                };
                let lead =
                    widgets::shimmer_text(ui, label, font.clone(), theme::text_muted(), clock);
                (label, lead.rect)
            };
            if waiting != Some(&ProviderRequestKind::UserInput) {
                let timer = ui.painter().layout_no_wrap(
                    format_elapsed(elapsed),
                    theme::mono(12.0),
                    theme::text_muted(),
                );
                let (slot, response) = ui.allocate_exact_size(timer.size(), Sense::hover());
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Label, true, timer.text())
                });
                let baseline = lead.top()
                    + first_baseline(&ui.painter().layout_no_wrap(
                        text.to_owned(),
                        font,
                        theme::text_muted(),
                    ));
                ui.painter().galley(
                    pos2(slot.left(), baseline - first_baseline(&timer)),
                    timer,
                    theme::text_muted(),
                );
                if ui.is_rect_visible(rect) {
                    let next_tenth = 100 - elapsed.rem_euclid(100);
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(next_tenth as u64));
                }
            }
        },
    );
    node
}

pub(super) fn format_elapsed(millis: i64) -> String {
    let tenths = millis.max(0) / 100;
    if tenths < 600 {
        format!("{}.{}s", tenths / 10, tenths % 10)
    } else {
        let rest = tenths % 600;
        format!("{}m {}.{}s", tenths / 600, rest / 10, rest % 10)
    }
}
