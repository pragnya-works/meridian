use super::SWATCH;
use super::themes::preview_rect;
use crate::theme::{self, Palette};
use crate::widgets;
use egui::{
    Color32, CornerRadius, Painter, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};

pub(super) fn tile(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    selected: bool,
    paint: impl FnOnce(&Painter, Rect),
) -> Response {
    let id = ui.make_persistent_id(("tile", label));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), selected, label));
    let hover = widgets::ease(ui, id.with("hover"), response.hovered());
    let ring = widgets::ease(ui, id.with("selected"), selected);
    let preview = preview_rect(rect);
    let radius = CornerRadius::same(theme::RADIUS_LG);
    let painter = ui
        .painter()
        .with_clip_rect(preview.intersect(ui.clip_rect()));
    paint(&painter, preview);
    ui.painter().rect_stroke(
        preview,
        radius,
        Stroke::new(
            1.0,
            theme::border_strong().lerp_to_gamma(theme::text_faint(), hover),
        ),
        StrokeKind::Inside,
    );
    if ring > 0.0 {
        ui.painter().rect_stroke(
            preview.expand(3.0),
            CornerRadius::same(theme::RADIUS_LG + 3),
            Stroke::new(2.0, theme::accent().gamma_multiply(ring)),
            StrokeKind::Inside,
        );
    }
    focus_ring(ui, &response, preview);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

pub(super) fn focus_ring(ui: &Ui, response: &Response, preview: Rect) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            preview.expand(3.0),
            CornerRadius::same(theme::RADIUS_LG + 3),
            Stroke::new(1.0, theme::accent_strong()),
            StrokeKind::Inside,
        );
    }
}

pub(super) fn swatch(
    ui: &mut Ui,
    center: egui::Pos2,
    palette: &Palette,
    picked: bool,
    label: &str,
) -> Response {
    let rect = Rect::from_center_size(center, Vec2::splat(SWATCH + 6.0));
    let response = ui.interact(rect, ui.make_persistent_id(label), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), picked, label));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    let painter = ui.painter();
    let radius = SWATCH / 2.0;
    painter.circle(
        center,
        radius,
        palette.bg,
        Stroke::new(
            1.0,
            theme::border_strong().lerp_to_gamma(theme::text_muted(), hover),
        ),
    );
    painter.circle_filled(center, radius * 0.42, palette.accent);
    if picked {
        painter.circle_stroke(center, radius + 2.5, Stroke::new(1.5, theme::accent()));
    }
    if response.has_focus() {
        painter.circle_stroke(
            center,
            radius + 2.5,
            Stroke::new(1.0, theme::accent_strong()),
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.on_hover_text(label)
}

pub(super) fn paint_preview(painter: &Painter, rect: Rect, palette: &Palette) {
    let radius = theme::RADIUS_LG;
    let (width, height) = (rect.width(), rect.height());
    let pad = (width * 0.05).clamp(6.0, 12.0);
    let bar = (height * 0.04).clamp(3.0, 5.0);
    let line = |x: f32, y: f32, length: f32, color: Color32| {
        painter.rect_filled(
            Rect::from_min_size(pos2(x, y - bar / 2.0), vec2(length.max(0.0), bar)),
            CornerRadius::same((bar / 2.0) as u8),
            color,
        );
    };
    painter.rect_filled(rect, CornerRadius::same(radius), palette.bg);

    let side = Rect::from_min_max(rect.min, pos2(rect.left() + width * 0.28, rect.bottom()));
    painter.rect_filled(
        side,
        CornerRadius {
            nw: radius,
            sw: radius,
            ne: 0,
            se: 0,
        },
        palette.sidebar,
    );
    let brand_y = side.top() + pad + bar;
    painter.circle_filled(pos2(side.left() + pad + bar, brand_y), bar, palette.accent);
    line(
        side.left() + pad + bar * 3.0,
        brand_y,
        side.width() * 0.4,
        palette.text_strong,
    );
    let row = (height * 0.13).max(8.0);
    for (index, length) in [0.56, 0.66, 0.46, 0.58].into_iter().enumerate() {
        let y = brand_y + row * (index as f32 + 1.4);
        let selected = index == 1;
        if selected {
            painter.rect_filled(
                Rect::from_min_max(
                    pos2(side.left() + pad * 0.5, y - row * 0.4),
                    pos2(side.right() - pad * 0.5, y + row * 0.4),
                ),
                CornerRadius::same(3),
                palette.surface_hover,
            );
        }
        let color = if selected {
            palette.text_strong
        } else {
            palette.text_faint
        };
        line(side.left() + pad, y, side.width() * length - pad, color);
    }

    let content = Rect::from_min_max(pos2(side.right(), rect.top()), rect.max).shrink(pad);
    let bubble = Rect::from_min_size(
        pos2(content.right() - content.width() * 0.44, content.top()),
        vec2(content.width() * 0.44, (height * 0.12).max(bar * 3.0)),
    );
    painter.rect_filled(bubble, CornerRadius::same(4), palette.surface_hover);
    line(
        bubble.left() + pad * 0.7,
        bubble.center().y,
        bubble.width() * 0.6,
        palette.text,
    );
    let mut y = bubble.bottom() + row * 0.6;
    for length in [0.84, 0.62] {
        line(
            content.left(),
            y,
            content.width() * length,
            palette.text_muted,
        );
        y += bar * 2.6;
    }
    let code = Rect::from_min_size(
        pos2(content.left(), y - bar),
        vec2(content.width() * 0.86, (height * 0.2).max(bar * 4.0)),
    );
    painter.rect(
        code,
        CornerRadius::same(4),
        palette.code,
        Stroke::new(1.0, palette.border),
        StrokeKind::Inside,
    );
    let mut x = code.left() + pad * 0.7;
    let code_y = code.top() + code.height() * 0.36;
    for (length, color) in [
        (0.14, palette.syntax_keyword),
        (0.24, palette.syntax_function),
        (0.3, palette.syntax_string),
    ] {
        line(x, code_y, code.width() * length, color);
        x += code.width() * length + bar * 1.4;
    }
    line(
        code.left() + pad * 0.7 + code.width() * 0.08,
        code.top() + code.height() * 0.68,
        code.width() * 0.4,
        palette.text_faint,
    );

    let composer = Rect::from_min_max(
        pos2(
            content.left(),
            content.bottom() - (height * 0.17).max(bar * 4.0),
        ),
        content.max,
    );
    painter.rect(
        composer,
        CornerRadius::same(5),
        palette.surface,
        Stroke::new(1.0, palette.border_strong),
        StrokeKind::Inside,
    );
    line(
        composer.left() + pad * 0.8,
        composer.center().y,
        composer.width() * 0.32,
        palette.text_faint,
    );
    painter.circle_filled(
        pos2(
            composer.right() - composer.height() * 0.5,
            composer.center().y,
        ),
        composer.height() * 0.28,
        palette.primary,
    );
}
