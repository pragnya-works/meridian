mod slider;
#[cfg(test)]
mod tests;

use crate::{theme, widgets};
use egui::{Align2, Color32, CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use meridian_provider::ModelOption;
use slider::{Scale, ends, held_level, slider};

pub(crate) const POPOVER_WIDTH: f32 = 312.0;
const PADDING: f32 = 16.0;
const TRACK_HEIGHT: f32 = 28.0;
const TRACK_RADIUS: f32 = 9.0;
const THUMB: f32 = 22.0;
const THUMB_GRIP: f32 = 6.0;
const ROLL: f64 = 0.22;
const PENDING_FOR: f64 = 4.0;

pub(crate) struct Level<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub description: &'a str,
}

pub(crate) fn levels(model: &ModelOption) -> Vec<Level<'_>> {
    model
        .reasoning_efforts
        .iter()
        .filter(|effort| {
            !(effort.label().eq_ignore_ascii_case("default")
                && model.default_reasoning_effort.as_deref() == Some(effort.id.as_str()))
        })
        .map(|effort| Level {
            id: &effort.id,
            label: effort.label(),
            description: &effort.description,
        })
        .collect()
}

pub(crate) struct Selection {
    pub explicit: Option<usize>,
    pub default: Option<usize>,
}

impl Selection {
    pub fn new(levels: &[Level<'_>], model: &ModelOption, effort: Option<&str>) -> Self {
        let index = |id: &str| levels.iter().position(|level| level.id == id);
        Self {
            explicit: effort.and_then(index),
            default: model.default_reasoning_effort.as_deref().and_then(index),
        }
    }
}

pub(crate) fn heat(index: usize, count: usize) -> f32 {
    match count.saturating_sub(index + 1) {
        0 if count > 1 => 1.0,
        1 if count >= 4 => 0.55,
        _ => 0.0,
    }
}

pub(crate) fn popover(
    ui: &mut Ui,
    levels: &[Level<'_>],
    selection: &Selection,
    motion: theme::Motion,
) -> Option<Option<String>> {
    ui.set_width(POPOVER_WIDTH);
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let id = ui.make_persistent_id("reasoning-effort");
    let now = ui.input(|input| input.time);
    let pending_id = id.with("pending");
    let pending = ui
        .data(|data| data.get_temp::<(Option<String>, f64)>(pending_id))
        .filter(|(_, at)| now - at < PENDING_FOR);
    let confirmed = selection.explicit.map(|index| levels[index].id.to_owned());
    let explicit = match &pending {
        Some((choice, _)) if *choice != confirmed => choice
            .as_deref()
            .and_then(|id| levels.iter().position(|level| level.id == id)),
        _ => {
            ui.data_mut(|data| data.remove::<(Option<String>, f64)>(pending_id));
            selection.explicit
        }
    };
    let shown = explicit.or(selection.default).unwrap_or(0);
    let mut change = None;

    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: PADDING as i8,
            right: PADDING as i8,
            top: 12,
            bottom: 14,
        })
        .show(ui, |ui| {
            ui.set_width(POPOVER_WIDTH - PADDING * 2.0);
            let held = held_level(ui, id, levels.len());
            let preview = held.unwrap_or(shown);
            let chosen = explicit.is_some() || held.is_some();
            if header(ui, id, levels, preview, explicit.is_none(), chosen) && explicit.is_some() {
                change = Some(None);
            }
            ui.add_space(10.0);
            ends(ui);
            ui.add_space(6.0);
            let scale = Scale {
                levels,
                shown,
                explicit: explicit.is_some(),
            };
            if let Some(index) = slider(ui, id, scale, motion) {
                change = Some(Some(levels[index].id.to_owned()));
            }
            ui.add_space(12.0);
            description(ui, levels, preview, chosen);
        });
    if let Some(choice) = &change {
        ui.data_mut(|data| data.insert_temp(pending_id, (choice.clone(), now)));
    }
    change
}

fn header(
    ui: &mut Ui,
    id: egui::Id,
    levels: &[Level<'_>],
    shown: usize,
    on_default: bool,
    chosen: bool,
) -> bool {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    let title = ui.painter().text(
        row.left_center(),
        Align2::LEFT_CENTER,
        "Effort",
        theme::medium(13.0),
        theme::text_muted(),
    );
    let reset = default_chip(ui, id, row, on_default);
    let color = match () {
        _ if !chosen => theme::text_muted(),
        _ if heat(shown, levels.len()) > 0.0 => theme::accent_strong(),
        _ => theme::text_strong(),
    };
    let space = Rect::from_min_max(
        pos2(title.right() + 6.0, row.top()),
        pos2(reset.rect.left() - 8.0, row.bottom()),
    );
    rolling_name(ui, id, space, levels, shown, color);
    reset.clicked()
}

fn default_chip(ui: &mut Ui, id: egui::Id, row: Rect, on_default: bool) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        "Model default".to_owned(),
        theme::medium(11.5),
        theme::text_faint(),
    );
    let size = vec2(galley.size().x + 16.0, 22.0);
    let rect = Rect::from_min_size(
        pos2(row.right() - size.x, row.center().y - size.y / 2.0),
        size,
    );
    let response = ui.interact(rect, id.with("default"), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            on_default,
            "Model default",
        )
    });
    let hover = widgets::ease(
        ui,
        response.id.with("hover"),
        response.hovered() || response.has_focus(),
    );
    let lit = widgets::ease(ui, response.id.with("lit"), on_default);
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS_SM),
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), lit.max(hover)),
        Stroke::new(1.0, theme::border().gamma_multiply(1.0 - lit)),
        StrokeKind::Inside,
    );
    painter.galley_with_override_text_color(
        rect.center() - galley.size() / 2.0,
        galley,
        theme::text_faint().lerp_to_gamma(theme::text(), lit.max(hover)),
    );
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS_SM),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    if response.hovered() && !on_default {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

#[derive(Clone, Default)]
struct Roll {
    from: String,
    to: String,
    up: bool,
    index: usize,
    at: f64,
}

fn rolling_name(
    ui: &mut Ui,
    id: egui::Id,
    space: Rect,
    levels: &[Level<'_>],
    shown: usize,
    color: Color32,
) {
    let now = ui.input(|input| input.time);
    let key = id.with("roll");
    let label = levels[shown].label;
    let mut roll = ui
        .data(|data| data.get_temp::<Roll>(key))
        .unwrap_or_else(|| Roll {
            to: label.to_owned(),
            index: shown,
            at: now - ROLL,
            ..Roll::default()
        });
    if roll.to != label {
        roll = Roll {
            from: std::mem::take(&mut roll.to),
            to: label.to_owned(),
            up: shown > roll.index,
            index: shown,
            at: now,
        };
    }
    let progress = ((now - roll.at) / ROLL).clamp(0.0, 1.0) as f32;
    if progress < 1.0 {
        ui.ctx().request_repaint();
    }
    let eased = 1.0 - (1.0 - progress).powi(3);
    let travel = if roll.up { 14.0 } else { -14.0 };
    let painter = ui.painter().with_clip_rect(space);
    for (text, offset, alpha) in [
        (&roll.from, -travel * eased, 1.0 - eased),
        (&roll.to, travel * (1.0 - eased), eased),
    ] {
        if text.is_empty() || alpha <= 0.0 {
            continue;
        }
        let galley = widgets::single_line(
            ui,
            text,
            theme::medium(13.0),
            color.gamma_multiply(alpha),
            space.width(),
        );
        painter.galley(
            pos2(
                space.left(),
                space.center().y - galley.size().y / 2.0 + offset,
            ),
            galley,
            color,
        );
    }
    ui.data_mut(|data| data.insert_temp(key, roll));
}

fn description(ui: &mut Ui, levels: &[Level<'_>], shown: usize, explicit: bool) {
    let width = ui.available_width();
    let font = theme::body(12.0);
    let height = levels
        .iter()
        .map(|level| {
            ui.painter()
                .layout(
                    level.description.to_owned(),
                    font.clone(),
                    theme::text_faint(),
                    width,
                )
                .size()
                .y
        })
        .fold(ui.text_style_height(&egui::TextStyle::Body), f32::max);
    let text = match levels[shown].description {
        "" if explicit => "",
        "" => "The model decides how long to think.",
        description => description,
    };
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let area = egui::UiBuilder::new()
        .max_rect(rect)
        .layout(egui::Layout::top_down(egui::Align::Min));
    ui.scope_builder(area, |ui| {
        ui.add(
            egui::Label::new(
                egui::RichText::new(text)
                    .font(font)
                    .color(theme::text_faint()),
            )
            .wrap(),
        );
    });
}
