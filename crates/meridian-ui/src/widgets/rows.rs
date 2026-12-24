//! Full-width rows, their hover and focus marks and single-line text.

use super::ease;
use crate::theme;
use egui::{
    Color32, CornerRadius, Response, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, vec2,
};

pub(super) fn hand_on_hover(ui: &Ui, response: &Response) {
    if response.hovered() && ui.is_enabled() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

pub(super) fn focus_ring(ui: &Ui, response: &Response, radius: impl Into<CornerRadius>) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            radius,
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
}

/// Clickable row background with hover feedback, returning the click
/// response. Content is laid out by `add_contents` inside the row, which
/// learns whether the pointer is over the row, including over its children.
pub fn row<R>(
    ui: &mut Ui,
    selected: bool,
    height: f32,
    label: &str,
    add_contents: impl FnOnce(&mut Ui, bool) -> R,
) -> (Response, R) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hovered = ui.is_enabled() && ui.rect_contains_pointer(rect);
    let hover = ease(ui, response.id.with("hover"), hovered);
    let fill = if selected {
        theme::surface_hover()
    } else {
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface(), hover)
    };
    // Rows sit flush on the grid; the plate leaves a hairline between them.
    let plate = rect.shrink2(vec2(0.0, 1.0));
    ui.painter()
        .rect_filled(plate, CornerRadius::same(theme::RADIUS), fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            plate,
            CornerRadius::same(theme::RADIUS),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    let inner = ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(ROW_INSET, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| add_contents(ui, hovered),
    );
    hand_on_hover(ui, &response);
    (response, inner.inner)
}

/// Horizontal padding inside a [`row`], shared by its leading glyph and its
/// trailing text.
pub(crate) const ROW_INSET: f32 = 8.0;

pub(crate) fn single_line(
    ui: &Ui,
    label: &str,
    font: egui::FontId,
    color: egui::Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), font, color);
    job.wrap.max_width = width.max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}
