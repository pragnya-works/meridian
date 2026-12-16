//! The reasoning effort popover: a stepped slider over the levels a model
//! offers, with the model's own default one click away.
//!
//! The thumb follows the pointer while dragged and springs onto the nearest
//! step. The level's name rolls as it changes, and the highest levels light a
//! pixel field behind the thumb.

use crate::effort_field::{self, Field};
use crate::theme;
use crate::widgets;
use egui::{
    Align2, Color32, CornerRadius, Key, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use meridian_provider::ModelOption;

pub(crate) const POPOVER_WIDTH: f32 = 312.0;
const PADDING: f32 = 16.0;
const TRACK_HEIGHT: f32 = 28.0;
const TRACK_RADIUS: f32 = 9.0;
const THUMB: f32 = 22.0;
/// How far the thumb widens into a grip while it is held.
const THUMB_GRIP: f32 = 6.0;
/// Seconds the level's name takes to roll to the next one.
const ROLL: f64 = 0.22;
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
}

/// How brightly a level lights the track: the top one fully, the one under it
/// partly when the scale is long enough for that to mean something.
pub(crate) fn heat(index: usize, count: usize) -> f32 {
    match count.saturating_sub(index + 1) {
        0 if count > 1 => 1.0,
        1 if count >= 4 => 0.55,
        _ => 0.0,
    }
}

/// Draws the popover body. Returns a change when the user picks a level
/// (`Some(Some(id))`) or goes back to the model default (`Some(None)`).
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
            top: 12,
            bottom: 14,
        })
        .show(ui, |ui| {
            ui.set_width(POPOVER_WIDTH - PADDING * 2.0);
            // While the thumb is held, the name and the text below preview
            // the level under it.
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

/// The control's name, the level it reads and the way back to the model's
/// default. Returns whether that was clicked.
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
    /// Whether the new level is higher, so names travel the way the thumb did.
    up: bool,
    index: usize,
    at: f64,
}

/// The level's name, sliding out as the next one slides in.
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

/// What moving along the scale trades.
fn ends(ui: &mut Ui) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 14.0), Sense::hover());
    for (point, align, text) in [
        (row.left_center(), Align2::LEFT_CENTER, "Faster"),
        (row.right_center(), Align2::RIGHT_CENTER, "Deeper"),
    ] {
        ui.painter()
            .text(point, align, text, theme::body(11.5), theme::text_faint());
    }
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
    /// Points per second while springing onto a step.
    speed: f32,
    /// When the pixel field last caught, if it is lit.
    lit_at: Option<f64>,
}

/// The level under a held thumb, from the last frame's track.
fn held_level(ui: &Ui, id: egui::Id, count: usize) -> Option<usize> {
    let thumb = ui.data(|data| data.get_temp::<Thumb>(id.with("thumb")))?;
    thumb
        .dragging
        .then(|| nearest_step(0.0, thumb.width, count, thumb.x))
}

/// The levels on the slider and the one it shows.
#[derive(Clone, Copy)]
struct Scale<'a> {
    levels: &'a [Level<'a>],
    shown: usize,
    /// The thread chose it, rather than inheriting the model's default.
    explicit: bool,
}

fn slider(ui: &mut Ui, id: egui::Id, scale: Scale<'_>, motion: theme::Motion) -> Option<usize> {
    let Scale {
        levels,
        shown,
        explicit,
    } = scale;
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
            placed: true,
            ..Thumb::default()
        };
    }
    let mut commit = follow_pointer(&mut thumb, &response, rect, count);
    if response.has_focus() {
        let step = key_step(ui, shown, count);
        commit = commit.or(step.filter(|step| *step != shown || !explicit));
    }
    let settle_to = commit.map_or(target, |index| step_x(left, right, index, count) - left);
    let still = motion.is_reduced();
    settle(ui, &mut thumb, settle_to, still);
    thumb.width = rect.width();
    ui.data_mut(|data| data.insert_temp(thumb_id, thumb));

    let held = thumb.dragging || response.is_pointer_button_down_on();
    let press = ui
        .ctx()
        .animate_bool_with_time(id.with("press"), held, 0.14);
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

    // A level the thread only inherits from the model stays unlit.
    let target_heat = if explicit || held {
        heat(under, count)
    } else {
        0.0
    };
    let glow = ui
        .ctx()
        .animate_value_with_time(id.with("heat"), target_heat, 0.25);
    let now = ui.input(|input| input.time);
    thumb.lit_at = (glow > 0.0).then(|| thumb.lit_at.unwrap_or(now));
    ui.data_mut(|data| data.insert_temp(thumb_id, thumb));
    if glow > 0.0 && !still {
        ui.ctx().request_repaint_after(widgets::ANIMATION_FRAME);
    }

    let centre = left + thumb.x;
    paint_rail(ui, rect, centre, explicit);
    if let Some(lit_at) = thumb.lit_at {
        effort_field::paint(
            ui.painter(),
            rect,
            TRACK_RADIUS,
            &Field {
                head: centre,
                reach: 0.45 + 0.55 * glow,
                strength: glow,
                age: (now - lit_at) as f32,
                still,
            },
        );
    }
    let mut picked = step_dots(ui, id, rect, centre, scale, glow);
    paint_thumb(ui, pos2(centre, rect.center().y), press, glow);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same((TRACK_RADIUS + 2.0) as u8),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Outside,
        );
    }
    if let Some(index) = commit.filter(|index| *index != shown || !explicit) {
        picked = Some(index);
    }
    picked
}

/// Moves the thumb with a drag, and returns the level a drag or click chose.
fn follow_pointer(
    thumb: &mut Thumb,
    response: &egui::Response,
    rect: Rect,
    count: usize,
) -> Option<usize> {
    let (left, right) = (rect.left(), rect.right());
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
        Some(nearest_step(left, right, count, left + thumb.x))
    } else if response.clicked()
        && let Some(pointer) = pointer
    {
        Some(nearest_step(left, right, count, pointer.x))
    } else {
        None
    }
}

/// The level an arrow, Home or End key moves to.
fn key_step(ui: &Ui, shown: usize, count: usize) -> Option<usize> {
    ui.input_mut(|input| {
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
    })
}

/// Springs a thumb that is not held towards `target`.
fn settle(ui: &Ui, thumb: &mut Thumb, target: f32, still: bool) {
    if thumb.dragging {
        thumb.speed = 0.0;
        return;
    }
    // A stiff, nearly critical spring: quick to leave, a hint of give on
    // landing.
    let dt = ui.input(|input| input.stable_dt).min(1.0 / 30.0);
    thumb.speed += ((target - thumb.x) * 520.0 - thumb.speed * 38.0) * dt;
    thumb.x += thumb.speed * dt;
    if still || ((target - thumb.x).abs() < 0.25 && thumb.speed.abs() < 8.0) {
        thumb.x = target;
        thumb.speed = 0.0;
    } else {
        ui.ctx().request_repaint();
    }
}

fn paint_rail(ui: &Ui, rect: Rect, thumb_x: f32, explicit: bool) {
    let painter = ui.painter();
    let radius = CornerRadius::same(TRACK_RADIUS as u8);
    painter.rect(
        rect,
        radius,
        theme::code(),
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
    // A model default reads as a suggestion, so its fill stays dim.
    let fill = Rect::from_min_max(
        rect.min,
        pos2(
            (thumb_x + THUMB / 2.0 + 3.0).min(rect.right()),
            rect.bottom(),
        ),
    );
    painter.rect_filled(
        fill,
        radius,
        theme::surface_hover().gamma_multiply(if explicit { 1.0 } else { 0.5 }),
    );
}

/// One dot per level, each a button for it. The dots give way to the light.
fn step_dots(
    ui: &mut Ui,
    id: egui::Id,
    track: Rect,
    thumb_x: f32,
    scale: Scale<'_>,
    glow: f32,
) -> Option<usize> {
    let Scale {
        levels,
        shown,
        explicit,
    } = scale;
    let count = levels.len();
    let spacing = if count > 1 {
        (track.width() - TRACK_HEIGHT) / (count - 1) as f32
    } else {
        track.width()
    };
    let mut picked = None;
    for (index, level) in levels.iter().enumerate() {
        let x = step_x(track.left(), track.right(), index, count);
        let target = Rect::from_center_size(
            pos2(x, track.center().y),
            vec2(spacing.min(24.0), track.height()),
        );
        let response = ui.interact(target, id.with(("level", index)), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::Button,
                ui.is_enabled(),
                index == shown,
                level.label,
            )
        });
        let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
        if (x - thumb_x).abs() > THUMB / 2.0 + 1.0 {
            let color = theme::text_faint()
                .gamma_multiply(0.55)
                .lerp_to_gamma(theme::text_strong(), hover);
            let fade = if x < thumb_x { 1.0 - glow } else { 1.0 };
            ui.painter().circle_filled(
                pos2(x, track.center().y),
                2.0 + hover,
                color.gamma_multiply(fade.max(hover)),
            );
        }
        // Picking the level a model default sits on still makes it explicit.
        if response.clicked() && (index != shown || !explicit) {
            picked = Some(index);
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        response.on_hover_text(level.label);
    }
    picked
}

fn paint_thumb(ui: &Ui, centre: egui::Pos2, press: f32, glow: f32) {
    let painter = ui.painter();
    let thumb = Rect::from_center_size(centre, vec2(THUMB + THUMB_GRIP * press, THUMB));
    let round = CornerRadius::same(7);
    if glow > 0.0 {
        for (spread, alpha) in [(6.0, 0.07), (4.0, 0.11), (2.0, 0.18)] {
            painter.rect_filled(
                thumb.expand(spread),
                CornerRadius::same(7 + spread as u8),
                theme::accent().gamma_multiply(alpha * glow),
            );
        }
    }
    painter.rect_filled(
        thumb.translate(vec2(0.0, 1.5)).expand(0.5),
        round,
        theme::shadow(110),
    );
    painter.rect_filled(thumb, round, theme::primary());
}

fn description(ui: &mut Ui, levels: &[Level<'_>], shown: usize, explicit: bool) {
    let width = ui.available_width();
    let font = theme::body(12.0);
    // Reserve the tallest description so the popover never changes size.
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
    // A menu justifies its rows, which would space a wrapped sentence out.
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

#[cfg(test)]
mod tests {
    use super::{heat, nearest_step, step_x};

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

    #[test]
    fn only_the_top_of_a_scale_lights_the_track() {
        assert_eq!([0, 1, 2].map(|index| heat(index, 3)), [0.0, 0.0, 1.0]);
        assert_eq!([1, 2, 3].map(|index| heat(index, 4)), [0.0, 0.55, 1.0]);
        assert_eq!(heat(0, 1), 0.0);
    }
}
