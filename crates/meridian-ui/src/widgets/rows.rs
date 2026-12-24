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
    let mut content = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(ROW_INSET, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let inner = add_contents(&mut content, hovered);
    hand_on_hover(ui, &response);
    (response, inner)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_stack_at_their_own_height_whatever_their_content_fills() {
        let ctx = egui::Context::default();
        let mut tops = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for _ in 0..3 {
                let (response, ()) = row(ui, false, 32.0, "Row", |ui, _| {
                    let rect = egui::Rect::from_min_size(ui.cursor().min, vec2(8.0, 8.0));
                    ui.painter().rect_filled(rect, 0.0, Color32::WHITE);
                });
                tops.push(response.rect.top());
            }
        });
        output.textures_delta.clear();
        assert_eq!(tops, [tops[0], tops[0] + 32.0, tops[0] + 64.0]);
    }
}
