use super::{Level, THUMB, THUMB_GRIP, TRACK_HEIGHT, TRACK_RADIUS, heat};
use crate::effort_field::{self, Field};
use crate::{theme, widgets};
use egui::{Align2, CornerRadius, Key, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

pub(super) fn ends(ui: &mut Ui) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 14.0), Sense::hover());
    for (point, align, text) in [
        (row.left_center(), Align2::LEFT_CENTER, "Faster"),
        (row.right_center(), Align2::RIGHT_CENTER, "Deeper"),
    ] {
        ui.painter()
            .text(point, align, text, theme::body(11.5), theme::text_faint());
    }
}

pub(super) fn step_x(left: f32, right: f32, index: usize, count: usize) -> f32 {
    let inset = TRACK_HEIGHT / 2.0;
    if count < 2 {
        return (left + right) / 2.0;
    }
    left + inset + (right - left - inset * 2.0) * index as f32 / (count - 1) as f32
}

pub(super) fn nearest_step(left: f32, right: f32, count: usize, x: f32) -> usize {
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
    pub(super) x: f32,
    pub(super) width: f32,
    dragging: bool,
    placed: bool,
    speed: f32,
    lit_at: Option<f64>,
}

pub(super) fn held_level(ui: &Ui, id: egui::Id, count: usize) -> Option<usize> {
    let thumb = ui.data(|data| data.get_temp::<Thumb>(id.with("thumb")))?;
    thumb
        .dragging
        .then(|| nearest_step(0.0, thumb.width, count, thumb.x))
}

#[derive(Clone, Copy)]
pub(super) struct Scale<'a> {
    pub(super) levels: &'a [Level<'a>],
    pub(super) shown: usize,
    pub(super) explicit: bool,
}

pub(super) fn slider(
    ui: &mut Ui,
    id: egui::Id,
    scale: Scale<'_>,
    motion: theme::Motion,
) -> Option<usize> {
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

fn settle(ui: &Ui, thumb: &mut Thumb, target: f32, still: bool) {
    if thumb.dragging {
        thumb.speed = 0.0;
        return;
    }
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
