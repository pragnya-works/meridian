use super::{ACTION, ACTION_GAP, GLYPH, GLYPH_GAP, LABEL_X, ROW};
use crate::theme;
use crate::widgets::{self, Icon, ROW_INSET};
use egui::{Align2, CornerRadius, Rect, RichText, Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2};

pub(super) fn footer_row(ui: &mut Ui, icon: Icon, label: &str) -> egui::Response {
    widgets::row(ui, false, ROW, label, |ui, hovered| {
        let slot = leading_slot(ui);
        let color = if hovered {
            theme::text()
        } else {
            theme::text_muted()
        };
        widgets::paint_icon(ui, slot, icon, color);
        ui.label(RichText::new(label).font(theme::body(13.0)).color(color));
    })
    .0
}

pub(super) fn brand(ui: &Ui, rect: Rect) {
    let mark = Rect::from_center_size(
        pos2(rect.left() + ROW_INSET + GLYPH / 2.0, rect.center().y),
        Vec2::splat(16.0),
    );
    widgets::paint_logomark(ui, mark);
    ui.painter().text(
        pos2(rect.left() + LABEL_X, rect.center().y),
        Align2::LEFT_CENTER,
        "Meridian",
        theme::medium(14.0),
        theme::text_strong(),
    );
}

pub(super) fn leading_slot(ui: &mut Ui) -> Rect {
    let (slot, _) = ui.allocate_exact_size(Vec2::splat(GLYPH), Sense::hover());
    ui.add_space(GLYPH_GAP);
    slot
}

pub(super) fn trailing_text(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::body(12.0))
            .color(theme::text_faint()),
    );
}

pub(super) fn note(ui: &mut Ui, x: f32, text: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    ui.painter().text(
        pos2(rect.left() + x, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        theme::body(13.0),
        theme::text_faint(),
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "the trailing row action needs its geometry, state, icon, and accessible labels as independent inputs"
)]
pub(super) fn trailing_button(
    ui: &mut Ui,
    edge: f32,
    y: f32,
    slot: usize,
    enabled: bool,
    icon: Icon,
    on: bool,
    label: &str,
    tooltip: &str,
) -> egui::Response {
    let center = pos2(edge - GLYPH / 2.0 - slot as f32 * (ACTION + ACTION_GAP), y);
    let mut child = ui
        .new_child(UiBuilder::new().max_rect(Rect::from_center_size(center, Vec2::splat(ACTION))));
    if !enabled {
        child.disable();
    }
    widgets::icon_button_with(&mut child, icon, ACTION, on, label, Some(tooltip))
}

pub(super) fn new_thread_button(ui: &mut Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "New thread")
    });
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    let radius = CornerRadius::same(theme::RADIUS);
    ui.painter().rect(
        rect,
        radius,
        theme::surface().lerp_to_gamma(theme::raised(), hover),
        Stroke::new(
            1.0,
            theme::border().lerp_to_gamma(theme::border_strong(), hover),
        ),
        egui::StrokeKind::Inside,
    );
    ui.painter().hline(
        rect.x_range().shrink(6.0),
        rect.top() + 1.5,
        Stroke::new(1.0, egui::Color32::from_white_alpha(8)),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    widgets::paint_icon(
        ui,
        Rect::from_min_size(
            pos2(rect.left() + ROW_INSET, rect.center().y - GLYPH / 2.0),
            Vec2::splat(GLYPH),
        ),
        Icon::Pencil,
        theme::text_strong(),
    );
    ui.painter().text(
        pos2(rect.left() + LABEL_X, rect.center().y),
        Align2::LEFT_CENTER,
        "New thread",
        theme::medium(13.0),
        theme::text_strong(),
    );
    let keys = shortcut_label();
    let size = widgets::keycap_size(ui, keys);
    let cap = Rect::from_min_size(
        pos2(
            rect.right() - ROW_INSET - size.x,
            rect.center().y - size.y / 2.0,
        ),
        size,
    );
    widgets::paint_keycap(ui, cap, keys);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

fn shortcut_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘N"
    } else {
        "Ctrl N"
    }
}
