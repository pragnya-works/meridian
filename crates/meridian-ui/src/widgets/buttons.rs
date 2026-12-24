//! Text, icon and copy buttons.

use super::icons::{ICON_INLINE, ICON_LABEL, ICON_TOOLBAR, Icon};
use super::{ease, focus_ring, hand_on_hover, paint_icon};
use crate::theme;
use egui::{
    Color32, CornerRadius, Pos2, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

pub(crate) const BUTTON_HEIGHT: f32 = 32.0;

pub(crate) fn button_width(ui: &Ui, leading: Option<Icon>, label: &str) -> f32 {
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), theme::medium(13.0), theme::text_strong());
    let icon_width = if leading.is_some() {
        ICON_INLINE + 6.0
    } else {
        0.0
    };
    let padding = if leading.is_some() { 10.0 } else { 12.0 };
    (galley.size().x + icon_width + padding + 12.0).ceil()
}

/// Text button with an optional leading icon. Sizes itself to content.
pub fn button(ui: &mut Ui, kind: ButtonKind, leading: Option<Icon>, label: &str) -> Response {
    let (fg, bg, hover_bg, border) = match kind {
        ButtonKind::Primary => (
            theme::on_primary(),
            theme::primary(),
            theme::primary_hover(),
            None,
        ),
        ButtonKind::Secondary => (
            theme::text_strong(),
            theme::raised(),
            theme::surface_hover(),
            Some(theme::border_strong()),
        ),
        ButtonKind::Ghost => (
            theme::text_muted(),
            Color32::TRANSPARENT,
            theme::surface_hover(),
            None,
        ),
        ButtonKind::Danger => (
            theme::danger(),
            Color32::TRANSPARENT,
            theme::danger_wash(),
            Some(theme::danger().gamma_multiply(0.32)),
        ),
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::medium(13.0), fg);
    let icon_width = if leading.is_some() {
        ICON_INLINE + 6.0
    } else {
        0.0
    };
    let padding = if leading.is_some() { 10.0 } else { 12.0 };
    // Whole points keep the outline crisp wherever the button is aligned.
    let size = vec2(button_width(ui, leading, label), BUTTON_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hover = ease(ui, response.id.with("hover"), response.hovered());
    let fg = if kind == ButtonKind::Ghost {
        fg.lerp_to_gamma(theme::text_strong(), hover)
    } else {
        fg
    };
    let radius = CornerRadius::same(theme::RADIUS);
    ui.painter().rect(
        rect,
        radius,
        bg.lerp_to_gamma(hover_bg, hover),
        border.map_or(Stroke::NONE, |color| Stroke::new(1.0_f32, color)),
        StrokeKind::Inside,
    );
    if kind == ButtonKind::Secondary {
        // A hairline top highlight gives depth without a glow.
        ui.painter().hline(
            rect.x_range().shrink(6.0),
            rect.top() + 1.5,
            Stroke::new(1.0, Color32::from_white_alpha(10)),
        );
    }
    focus_ring(ui, &response, radius);
    let mut x = rect.left() + padding;
    if let Some(leading) = leading {
        let icon_rect = Rect::from_center_size(
            pos2(x + ICON_INLINE / 2.0, rect.center().y),
            Vec2::splat(ICON_INLINE),
        );
        paint_icon(ui, icon_rect, leading, fg);
        x += icon_width;
    }
    ui.painter()
        .galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    hand_on_hover(ui, &response);
    response
}

fn glyph_size(button: f32) -> f32 {
    if button < 28.0 {
        ICON_INLINE
    } else if button < 36.0 {
        ICON_LABEL
    } else {
        ICON_TOOLBAR
    }
}

/// Square icon-only button.
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, tooltip: &str) -> Response {
    icon_button_with(ui, icon, size, false, tooltip, Some(tooltip))
}

/// Icon button with its own accessible label, lit while `on` so it can act
/// as a view toggle. Pass no tooltip when the caller adds a richer one.
pub(crate) fn icon_button_with(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    on: bool,
    label: &str,
    tooltip: Option<&str>,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hover = ease(ui, response.id.with("hover"), response.hovered() || on);
    let radius = CornerRadius::same(if size < 28.0 {
        theme::RADIUS_SM
    } else {
        theme::RADIUS
    });
    ui.painter().rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    focus_ring(ui, &response, radius);
    let glyph = glyph_size(size);
    paint_icon(
        ui,
        Rect::from_center_size(rect.center(), Vec2::splat(glyph)),
        icon,
        theme::text_muted().lerp_to_gamma(theme::text_strong(), hover),
    );
    hand_on_hover(ui, &response);
    match tooltip {
        Some(tooltip) => response.on_hover_text(tooltip),
        None => response,
    }
}

/// An icon button at a fixed center position, for chrome that paints its
/// own layout instead of flowing with egui's.
pub(crate) fn icon_button_at(
    ui: &mut Ui,
    center: Pos2,
    icon: Icon,
    size: f32,
    label: &str,
) -> Response {
    let rect = Rect::from_center_size(center, Vec2::splat(size));
    let response = ui.interact(
        rect,
        ui.scope_id()
            .with((label, center.x as i32, center.y as i32)),
        Sense::click(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hover = ease(ui, response.id.with("hover"), response.hovered());
    let radius = CornerRadius::same(if size < 28.0 {
        theme::RADIUS_SM
    } else {
        theme::RADIUS
    });
    ui.painter().rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    focus_ring(ui, &response, radius);
    paint_icon(
        ui,
        Rect::from_center_size(center, Vec2::splat(glyph_size(size))),
        icon,
        theme::text_muted().lerp_to_gamma(theme::text_strong(), hover),
    );
    hand_on_hover(ui, &response);
    response.on_hover_text(label)
}

/// Whether `id` was copied recently, scheduling the repaint that resets it.
pub(crate) fn recently_copied(ui: &Ui, id: egui::Id) -> bool {
    let now = ui.input(|input| input.time);
    match ui.data(|data| data.get_temp::<f64>(id)) {
        Some(until) if until > now => {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(until - now));
            true
        }
        _ => false,
    }
}

fn copy_on_click(ui: &Ui, id: egui::Id, response: &Response, text: &str) {
    if response.clicked() {
        ui.copy_text(text.to_owned());
        let until = ui.input(|input| input.time) + 1.4;
        ui.data_mut(|data| data.insert_temp(id, until));
        ui.ctx().request_repaint();
    }
}

pub(crate) fn copy_button(
    ui: &mut Ui,
    id: egui::Id,
    size: f32,
    text: &str,
    label: &str,
    feedback: &str,
) -> Response {
    let (icon, tooltip) = if recently_copied(ui, id) {
        (Icon::Check, feedback)
    } else {
        (Icon::Copy, label)
    };
    let response = icon_button(ui, icon, size, tooltip);
    copy_on_click(ui, id, &response, text);
    response
}

/// Copy control with a visible label, for panels with a header row.
pub(crate) fn copy_label_button(
    ui: &mut Ui,
    id: egui::Id,
    text: &str,
    label: &str,
    feedback: &str,
) -> Response {
    let copied = recently_copied(ui, id);
    let (icon, caption, accessible) = if copied {
        (Icon::Check, "Copied", feedback)
    } else {
        (Icon::Copy, "Copy", label)
    };
    let galley =
        ui.painter()
            .layout_no_wrap(caption.to_owned(), theme::medium(12.0), theme::text_muted());
    // The width fits the longer caption so the button never shifts.
    let width = ui
        .painter()
        .layout_no_wrap(
            "Copied".to_owned(),
            theme::medium(12.0),
            theme::text_muted(),
        )
        .size()
        .x
        + ICON_INLINE
        + 5.0
        + 16.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), accessible));
    let hover = ease(ui, response.id.with("hover"), response.hovered());
    let radius = CornerRadius::same(theme::RADIUS_SM);
    ui.painter().rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    focus_ring(ui, &response, radius);
    let color = if copied {
        theme::success()
    } else {
        theme::text_muted().lerp_to_gamma(theme::text_strong(), hover)
    };
    let content = ICON_INLINE + 5.0 + galley.size().x;
    let left = rect.center().x - content / 2.0;
    paint_icon(
        ui,
        Rect::from_center_size(
            pos2(left + ICON_INLINE / 2.0, rect.center().y),
            Vec2::splat(ICON_INLINE),
        ),
        icon,
        color,
    );
    ui.painter().galley(
        pos2(
            left + ICON_INLINE + 5.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
    hand_on_hover(ui, &response);
    copy_on_click(ui, id, &response, text);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    use egui::{Rect, Shape, Vec2};

    #[test]
    fn attachment_glyph_matches_inline_scale_with_a_toolbar_hit_target() {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let mut target = Rect::NOTHING;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            target = icon_button(ui, Icon::Paperclip, 32.0, "Attach files").rect;
        });
        output.textures_delta.clear();
        let glyph = output
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Rect(rect) if rect.brush.is_some() => Some(rect.rect),
                _ => None,
            })
            .expect("attachment glyph is painted");
        assert_eq!(target.size(), Vec2::splat(32.0));
        assert_eq!(glyph.size(), Vec2::splat(16.0));
        assert_eq!(glyph.center(), target.center());
    }
}
