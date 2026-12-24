use super::FOOTER;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{Align2, Color32, CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

pub(crate) fn footer(ui: &mut Ui, connected: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), FOOTER), Sense::hover());
    let radius = CornerRadius {
        nw: 0,
        ne: 0,
        sw: theme::RADIUS_LG - 1,
        se: theme::RADIUS_LG - 1,
    };
    ui.painter().rect_filled(rect, radius, theme::surface());
    ui.painter().hline(
        rect.x_range(),
        rect.top() + 0.5,
        Stroke::new(1.0, theme::border()),
    );
    let y = rect.center().y;
    let mut x = rect.left() + 12.0;
    let hints: &[(&str, &str)] = if connected {
        &[("↵", "Add"), ("⇥", "Complete"), ("↑↓", "Move")]
    } else {
        &[]
    };
    for (keys, label) in hints {
        x = hint(ui, x, y, keys, label) + 14.0;
    }
    let size = widgets::keycap_size(ui, "esc");
    let label =
        ui.painter()
            .layout_no_wrap("Close".to_owned(), theme::body(11.0), theme::text_faint());
    let start = rect.right() - 12.0 - label.size().x - 5.0 - size.x;
    hint(ui, start, y, "esc", "Close");
}

fn hint(ui: &Ui, x: f32, y: f32, keys: &str, label: &str) -> f32 {
    let size = widgets::keycap_size(ui, keys);
    let cap = Rect::from_min_size(pos2(x, (y - size.y / 2.0).round()), size);
    widgets::paint_keycap(ui, cap, keys);
    let rect = ui.painter().text(
        pos2(cap.right() + 5.0, y),
        Align2::LEFT_CENTER,
        label,
        theme::body(11.0),
        theme::text_faint(),
    );
    rect.right()
}

pub(crate) fn pointer_on_hover(ui: &Ui, response: &egui::Response) {
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

pub(crate) fn shortcut_button(ui: &mut Ui, label: &str, keys: &str) -> egui::Response {
    let painter = ui.painter();
    let text = painter.layout_no_wrap(label.to_owned(), theme::medium(13.0), theme::on_primary());
    let shortcut_ink = theme::on_primary().gamma_multiply(0.55);
    let (parts, keys_width) = shortcut_parts(ui, keys, shortcut_ink);
    let size = vec2(
        (14.0 + text.size().x + 8.0 + keys_width + 12.0).ceil(),
        widgets::BUTTON_HEIGHT,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    let radius = CornerRadius::same(theme::RADIUS);
    ui.painter().rect_filled(
        rect,
        radius,
        theme::primary().lerp_to_gamma(theme::primary_hover(), hover),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    let mut x = rect.left() + 14.0;
    let text_width = text.size().x;
    ui.painter().galley(
        pos2(x, rect.center().y - text.size().y / 2.0),
        text,
        theme::on_primary(),
    );
    x += text_width + 8.0;
    for part in parts {
        match part {
            ShortcutPart::Command => {
                let glyph = Rect::from_min_size(pos2(x, rect.center().y - 5.5), Vec2::splat(11.0));
                widgets::paint_icon(ui, glyph, Icon::Command, shortcut_ink);
                x += 11.0;
            }
            ShortcutPart::Text(galley) => {
                let width = galley.size().x;
                ui.painter().galley(
                    pos2(x, rect.center().y - galley.size().y / 2.0),
                    galley,
                    shortcut_ink,
                );
                x += width;
            }
        }
    }
    pointer_on_hover(ui, &response);
    response
}

enum ShortcutPart {
    Command,
    Text(std::sync::Arc<egui::Galley>),
}

fn shortcut_parts(ui: &Ui, keys: &str, color: Color32) -> (Vec<ShortcutPart>, f32) {
    let mut parts = vec![];
    let mut width = 0.0;
    for (index, text) in keys.split('⌘').enumerate() {
        if index > 0 {
            parts.push(ShortcutPart::Command);
            width += 11.0;
        }
        if !text.is_empty() {
            let galley = ui
                .painter()
                .layout_no_wrap(text.to_owned(), theme::medium(11.0), color);
            width += galley.size().x;
            parts.push(ShortcutPart::Text(galley));
        }
    }
    (parts, width)
}
