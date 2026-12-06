//! The reasoning effort popover: a stepped slider over the levels a model
//! offers, with the model's own default one click away.
//!
//! The thumb follows the pointer while dragged, widens into a grip and lifts
//! a label with the level under it, then settles on the nearest step.

use crate::pickers::{self, Choice};
use crate::theme;
use crate::widgets;
use egui::{
    Color32, CornerRadius, Key, Modifiers, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2,
};
use meridian_provider::ModelOption;

pub(crate) const POPOVER_WIDTH: f32 = 312.0;
const PADDING: f32 = 16.0;
const TRACK_HEIGHT: f32 = 28.0;
const THUMB: f32 = 22.0;
/// How far the thumb widens into a grip while it is held.
const THUMB_GRIP: f32 = 12.0;
/// Seconds an optimistic choice is shown while the thread update arrives.
const PENDING_FOR: f64 = 4.0;

pub(crate) struct Level<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub description: &'a str,
}

/// The efforts a model offers, in its order. An entry that only restates the
/// model default is left out; the default has its own row.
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
    /// The level the thread asked for, if any.
    pub explicit: Option<usize>,
    /// Where the model's default sits on the scale, when it is one of them.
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

    pub fn shown(&self) -> usize {
        self.explicit.or(self.default).unwrap_or(0)
    }
}

/// Draws the popover body. Returns a change when the user picks a level
/// (`Some(Some(id))`) or goes back to the model default (`Some(None)`).
pub(crate) fn popover(
    ui: &mut Ui,
    levels: &[Level<'_>],
    selection: &Selection,
) -> Option<Option<String>> {
    ui.set_width(POPOVER_WIDTH);
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let id = ui.make_persistent_id("reasoning-effort");
    let now = ui.input(|input| input.time);
    // The thread update that confirms a choice takes a round trip; show the
    // choice meanwhile instead of letting the thumb spring back.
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
            top: 14,
            bottom: 14,
        })
        .show(ui, |ui| {
            ui.set_width(POPOVER_WIDTH - PADDING * 2.0);
            // While the thumb is held, the text below previews the level
            // under it and the header value gives way to the lifted label.
            let held = held_level(ui, id, levels.len());
            let lifted = ui
                .ctx()
                .animate_bool_with_time(id.with("lifted"), held.is_some(), 0.14);
            let preview = held.unwrap_or(shown);
            header(ui, levels, explicit, shown, 1.0 - lifted);
            ui.add_space(18.0);
            if let Some(index) = slider(ui, id, levels, shown, explicit.is_some()) {
                change = Some(Some(levels[index].id.to_owned()));
            }
            ui.add_space(10.0);
            if let Some(index) = step_labels(ui, id, levels, preview, explicit.is_some()) {
                change = Some(Some(levels[index].id.to_owned()));
            }
            ui.add_space(14.0);
            description(ui, levels, preview, explicit.is_some() || held.is_some());
        });
    let rule = ui.available_rect_before_wrap();
    ui.painter().hline(
        rule.x_range(),
        rule.top() + 0.5,
        Stroke::new(1.0, theme::border()),
    );
    egui::Frame::new()
        .inner_margin(egui::Margin::same(4))
        .show(ui, |ui| {
            let default_label = selection.default.map(|index| levels[index].label);
            let detail = match default_label {
                Some(label) => format!("{label}, chosen by the model"),
                None => "Let the model decide".to_owned(),
            };
            if pickers::choice(
                ui,
                Choice {
                    detail: Some(&detail),
                    ..Choice::new(explicit.is_none(), "Model default")
                },
            ) && explicit.is_some()
            {
                change = Some(None);
            }
        });
    if let Some(choice) = &change {
        ui.data_mut(|data| data.insert_temp(pending_id, (choice.clone(), now)));
    }
    change
}

fn header(ui: &mut Ui, levels: &[Level<'_>], explicit: Option<usize>, shown: usize, opacity: f32) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Reasoning effort")
                .font(theme::medium(13.0))
                .color(theme::text_strong()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (text, color) = match explicit {
                Some(_) => (levels[shown].label, theme::accent_strong()),
                None => ("Model default", theme::text_faint()),
            };
            ui.label(
                egui::RichText::new(text)
                    .font(theme::medium(12.5))
                    .color(color.gamma_multiply(opacity)),
            );
        });
    });
}

/// Where step `index` of `count` sits along a track spanning `left..right`.
fn step_x(left: f32, right: f32, index: usize, count: usize) -> f32 {
    let inset = TRACK_HEIGHT / 2.0;
    if count < 2 {
        return (left + right) / 2.0;
    }
    left + inset + (right - left - inset * 2.0) * index as f32 / (count - 1) as f32
}

fn nearest_step(left: f32, right: f32, count: usize, x: f32) -> usize {
    (0..count)
        .min_by(|a, b| {
            (step_x(left, right, *a, count) - x)
                .abs()
                .total_cmp(&(step_x(left, right, *b, count) - x).abs())
        })
        .unwrap_or(0)
}

#[derive(Clone, Copy, Default)]
struct Thumb {
    /// Thumb centre, relative to the track's left edge.
    x: f32,
    /// Track width when the thumb was last drawn.
    width: f32,
    dragging: bool,
    placed: bool,
}

/// The level under a held thumb, from the last frame's track.
fn held_level(ui: &Ui, id: egui::Id, count: usize) -> Option<usize> {
    let thumb = ui.data(|data| data.get_temp::<Thumb>(id.with("thumb")))?;
    thumb
        .dragging
        .then(|| nearest_step(0.0, thumb.width, count, thumb.x))
}

fn slider(
    ui: &mut Ui,
    id: egui::Id,
    levels: &[Level<'_>],
    shown: usize,
    explicit: bool,
) -> Option<usize> {
    let count = levels.len();
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), TRACK_HEIGHT),
        Sense::click_and_drag(),
    );
    let (left, right) = (rect.left(), rect.right());
    let thumb_id = id.with("thumb");
    let mut thumb = ui
        .data(|data| data.get_temp::<Thumb>(thumb_id))
        .unwrap_or_default();
    let target = step_x(left, right, shown, count) - left;
    if !thumb.placed {
        thumb = Thumb {
            x: target,
            width: rect.width(),
            dragging: false,
            placed: true,
        };
    }
    let mut commit = None;
    let pointer = response.interact_pointer_pos();
    if response.drag_started() {
        thumb.dragging = true;
    }
    if thumb.dragging
        && let Some(pointer) = pointer
    {
        let inset = TRACK_HEIGHT / 2.0;
        thumb.x = (pointer.x - left).clamp(inset, rect.width() - inset);
    }
    if response.drag_stopped() {
        thumb.dragging = false;
        commit = Some(nearest_step(left, right, count, left + thumb.x));
    } else if response.clicked()
        && let Some(pointer) = pointer
    {
        commit = Some(nearest_step(left, right, count, pointer.x));
    }
    if response.has_focus() {
        let step = ui.input_mut(|input| {
            if input.consume_key(Modifiers::NONE, Key::ArrowLeft)
                || input.consume_key(Modifiers::NONE, Key::ArrowDown)
            {
                Some(shown.saturating_sub(1))
            } else if input.consume_key(Modifiers::NONE, Key::ArrowRight)
                || input.consume_key(Modifiers::NONE, Key::ArrowUp)
            {
                Some((shown + 1).min(count - 1))
            } else if input.consume_key(Modifiers::NONE, Key::Home) {
                Some(0)
            } else if input.consume_key(Modifiers::NONE, Key::End) {
                Some(count - 1)
            } else {
                None
            }
        });
        commit = commit.or(step.filter(|step| *step != shown || !explicit));
    }
    let settle_to = commit.map_or(target, |index| step_x(left, right, index, count) - left);
    if !thumb.dragging {
        // Ease toward the step: quick to leave, soft to land.
        let dt = ui.input(|input| input.stable_dt).min(0.05);
        let blend = 1.0 - (-dt * 16.0).exp();
        thumb.x += (settle_to - thumb.x) * blend;
        if (settle_to - thumb.x).abs() < 0.25 {
            thumb.x = settle_to;
        } else {
            ui.ctx().request_repaint();
        }
    }
    thumb.width = rect.width();
    ui.data_mut(|data| data.insert_temp(thumb_id, thumb));

    let held = thumb.dragging || response.is_pointer_button_down_on();
    let press = ui
        .ctx()
        .animate_bool_with_time(id.with("press"), held, 0.14);
    let hover = widgets::ease(ui, id.with("hover"), response.hovered() || held);
    let under = nearest_step(left, right, count, left + thumb.x);
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::slider(
            ui.is_enabled(),
            under as f64,
            format!("Reasoning effort: {}", levels[under].label),
        );
        info.value = Some(under as f64);
        info
    });
    if response.hovered() || held {
        ui.ctx().set_cursor_icon(if held {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::Grab
        });
    }
    paint_track(ui, rect, thumb.x, press, hover, explicit, levels.len());
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same((TRACK_HEIGHT / 2.0 + 2.0) as u8),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Outside,
        );
    }
    if press > 0.01 {
        paint_bubble(ui, rect, left + thumb.x, levels[under].label, press);
    }
    commit.filter(|index| *index != shown || !explicit)
}

fn paint_track(
    ui: &Ui,
    rect: Rect,
    thumb_x: f32,
    press: f32,
    hover: f32,
    explicit: bool,
    count: usize,
) {
    let painter = ui.painter();
    let radius = CornerRadius::same((TRACK_HEIGHT / 2.0) as u8);
    painter.rect(
        rect,
        radius,
        theme::code(),
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
    let centre = rect.left() + thumb_x;
    let thumb_width = THUMB + THUMB_GRIP * press;
    // The fill reaches past the thumb so its rounded end hides behind it.
    let fill_right = (centre + thumb_width / 2.0 + 3.0).min(rect.right());
    let fill = Rect::from_min_max(rect.min, pos2(fill_right, rect.bottom()));
    // A model default reads as a suggestion, so its fill stays dim.
    let base = if explicit {
        theme::accent().lerp_to_gamma(theme::accent_wash(), 0.18)
    } else {
        theme::accent_wash().lerp_to_gamma(theme::accent(), 0.32)
    };
    painter.rect_filled(fill, radius, base);
    painter.hline(
        (fill.left() + 10.0)..=(fill.right() - 10.0).max(fill.left() + 10.0),
        fill.top() + 1.5,
        Stroke::new(
            1.0,
            Color32::from_white_alpha(if explicit { 26 } else { 12 }),
        ),
    );
    for index in 0..count {
        let x = step_x(rect.left(), rect.right(), index, count);
        if (x - centre).abs() < thumb_width / 2.0 + 2.0 {
            continue;
        }
        let color = if x < fill_right {
            Color32::from_white_alpha(if explicit { 90 } else { 56 })
        } else {
            theme::text_faint().gamma_multiply(0.6)
        };
        painter.rect_filled(
            Rect::from_center_size(pos2(x, rect.center().y), vec2(1.5, 8.0)),
            CornerRadius::same(1),
            color,
        );
    }
    let height = THUMB + hover;
    let thumb = Rect::from_center_size(pos2(centre, rect.center().y), vec2(thumb_width, height));
    let round = CornerRadius::same((height / 2.0) as u8);
    painter.rect_filled(
        thumb.translate(vec2(0.0, 1.0)).expand(0.5),
        round,
        theme::shadow(90),
    );
    painter.rect_filled(thumb, round, theme::primary());
    let grip = theme::on_primary().gamma_multiply(0.45);
    let spread = 3.0 * press;
    for offset in [-spread, spread] {
        painter.rect_filled(
            Rect::from_center_size(pos2(centre + offset, thumb.center().y), vec2(1.5, 8.0)),
            CornerRadius::same(1),
            grip,
        );
    }
}

/// The level label that rises out of the track while the thumb is held.
fn paint_bubble(ui: &Ui, track: Rect, x: f32, label: &str, press: f32) {
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(
        label.to_owned(),
        theme::medium(12.0),
        theme::text_strong().gamma_multiply(press),
    );
    let size = vec2(galley.size().x + 16.0, 24.0);
    let bounds = ui.clip_rect();
    let centre_x = x.clamp(
        bounds.left() + size.x / 2.0 + 2.0,
        bounds.right() - size.x / 2.0 - 2.0,
    );
    let lift = 6.0 * (1.0 - press);
    let bubble = Rect::from_center_size(
        pos2(centre_x, track.top() - 8.0 - size.y / 2.0 + lift),
        size,
    );
    painter.rect(
        bubble,
        CornerRadius::same(theme::RADIUS),
        theme::surface_hover().gamma_multiply(press),
        Stroke::new(1.0, theme::border_strong().gamma_multiply(press)),
        StrokeKind::Inside,
    );
    let tip = pos2(x, bubble.bottom() + 4.0);
    painter.add(Shape::convex_polygon(
        vec![
            pos2(x - 4.0, bubble.bottom() - 0.5),
            pos2(x + 4.0, bubble.bottom() - 0.5),
            tip,
        ],
        theme::surface_hover().gamma_multiply(press),
        Stroke::NONE,
    ));
    painter.galley(
        bubble.center() - galley.size() / 2.0,
        galley,
        theme::text_strong(),
    );
}

/// Level names under their ticks. Each is a button that jumps to its level.
/// When the names would collide, only the ends and the current one show,
/// and the rest stay reachable as unlabeled targets.
fn step_labels(
    ui: &mut Ui,
    id: egui::Id,
    levels: &[Level<'_>],
    shown: usize,
    explicit: bool,
) -> Option<usize> {
    let count = levels.len();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
    let font = theme::body(12.0);
    let galleys = levels
        .iter()
        .map(|level| {
            ui.painter()
                .layout_no_wrap(level.label.to_owned(), font.clone(), theme::text_faint())
        })
        .collect::<Vec<_>>();
    let place = |index: usize| {
        let width = galleys[index].size().x;
        let x = step_x(rect.left(), rect.right(), index, count) - width / 2.0;
        Rect::from_min_size(
            pos2(x.clamp(rect.left(), rect.right() - width), rect.top()),
            vec2(width, rect.height()),
        )
    };
    let crowded = (1..count).any(|index| place(index - 1).right() + 8.0 > place(index).left());
    let visible = |index: usize| {
        !crowded
            || index == shown
            || ((index == 0 || index == count - 1)
                && !place(index)
                    .expand2(vec2(8.0, 0.0))
                    .intersects(place(shown)))
    };
    let spacing = if count > 1 {
        (rect.width() - TRACK_HEIGHT) / (count - 1) as f32
    } else {
        rect.width()
    };
    let mut picked = None;
    for index in 0..count {
        let target = if visible(index) {
            place(index).expand2(vec2(4.0, 2.0))
        } else {
            Rect::from_center_size(
                pos2(
                    step_x(rect.left(), rect.right(), index, count),
                    rect.center().y,
                ),
                vec2(spacing.min(24.0), rect.height()),
            )
        };
        let response = ui.interact(target, id.with(("level", index)), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::Button,
                ui.is_enabled(),
                index == shown,
                levels[index].label,
            )
        });
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
        let active = widgets::ease(ui, response.id.with("active"), index == shown);
        if visible(index) {
            let color = theme::text_faint()
                .lerp_to_gamma(theme::text(), hover)
                .lerp_to_gamma(theme::text_strong(), active);
            ui.painter()
                .galley(place(index).min, galleys[index].clone(), color);
        }
        // Picking the level a model default sits on still makes it explicit.
        if response.clicked() && (index != shown || !explicit) {
            picked = Some(index);
        }
    }
    picked
}

fn description(ui: &mut Ui, levels: &[Level<'_>], shown: usize, explicit: bool) {
    let width = ui.available_width();
    let font = theme::body(12.5);
    // Reserve the tallest description so the popover never changes size.
    let height = levels
        .iter()
        .map(|level| {
            ui.painter()
                .layout(
                    level.description.to_owned(),
                    font.clone(),
                    theme::text_muted(),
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
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.add(
            egui::Label::new(
                egui::RichText::new(text)
                    .font(font)
                    .color(theme::text_muted()),
            )
            .wrap(),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::{nearest_step, step_x};

    #[test]
    fn steps_span_the_track_inside_the_thumb_radius_and_snap_to_the_nearest() {
        let (left, right) = (0.0, 228.0);
        assert_eq!(step_x(left, right, 0, 4), 14.0);
        assert_eq!(step_x(left, right, 3, 4), 214.0);
        assert_eq!(step_x(left, right, 0, 1), 114.0);
        assert_eq!(nearest_step(left, right, 4, 0.0), 0);
        assert_eq!(nearest_step(left, right, 4, 90.0), 1);
        assert_eq!(nearest_step(left, right, 4, 130.0), 2);
        assert_eq!(nearest_step(left, right, 4, 999.0), 3);
    }
}
