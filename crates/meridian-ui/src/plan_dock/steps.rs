use super::{
    ANIMATION_FRAME, Dock, EntryStatus, MARK, PROGRESS_HEIGHT, PROGRESS_SECONDS, PlanEntry,
    ROW_HEIGHT, ROW_INSET, ROW_TEXT_INSET, SPINNER_TURN_SECONDS, ellipsized_line,
};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, CornerRadius, Layout, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo, pos2, vec2,
};

pub(super) fn progress_line(ui: &mut Ui, dock: &Dock) {
    let plan = &dock.plan;
    let width = ui.available_width();
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, PROGRESS_HEIGHT * dock.openness), Sense::hover());
    let label = format!(
        "{} of {} plan steps complete",
        plan.done,
        plan.entries.len()
    );
    response.widget_info(|| {
        WidgetInfo::labeled(
            egui::Role::ProgressIndicator,
            ui.is_enabled(),
            label.clone(),
        )
    });
    if dock.openness < 0.01 {
        return;
    }
    let fade = dock.openness;
    ui.painter()
        .rect_filled(rect, 0.0, theme::border().gamma_multiply(fade));
    let target = plan.done as f32 / plan.entries.len() as f32;
    let fraction = ui.ctx().animate_value_with_time(
        egui::Id::unique(("plan-progress", plan.id.as_str())),
        target,
        PROGRESS_SECONDS,
    );
    let fill = Rect::from_min_size(rect.min, vec2(rect.width() * fraction, rect.height()));
    if fill.width() > 0.5 {
        let mut mesh = egui::Mesh::default();
        let start = theme::text_strong().gamma_multiply(0.82 * fade);
        let end = theme::accent_strong().gamma_multiply(0.92 * fade);
        mesh.colored_vertex(fill.left_top(), start);
        mesh.colored_vertex(fill.right_top(), end);
        mesh.colored_vertex(fill.right_bottom(), end);
        mesh.colored_vertex(fill.left_bottom(), start);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(egui::Shape::mesh(mesh));
    }
}

pub(super) fn steps(ui: &mut Ui, dock: &Dock) {
    let width = ui.available_width();
    let full_height = dock.list_height();
    let height = full_height * dock.openness;
    if height < 0.5 {
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let mut list = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("plan-steps")
            .max_rect(Rect::from_min_size(rect.min, vec2(width, full_height)))
            .layout(Layout::top_down(Align::Min)),
    );
    list.shrink_clip_rect(rect);
    list.multiply_opacity(dock.openness);
    egui::ScrollArea::vertical()
        .id_salt(("plan-steps", dock.plan.id.as_str()))
        .max_height(full_height)
        .min_scrolled_height(full_height)
        .auto_shrink([false, true])
        .show(&mut list, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(8.0);
            for entry in &dock.plan.entries {
                step(ui, entry);
            }
            ui.add_space(8.0);
        });
}

fn step(ui: &mut Ui, entry: &PlanEntry) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
    response.widget_info(|| {
        WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), entry.content.clone())
    });
    let row = rect.shrink2(vec2(ROW_INSET, 0.0));
    if !ui.is_rect_visible(row) {
        return;
    }
    let current = entry.status == EntryStatus::InProgress;
    if current {
        ui.painter()
            .rect_filled(row, CornerRadius::same(theme::RADIUS), theme::accent_wash());
        ui.painter().rect_filled(
            Rect::from_min_size(
                row.left_top() + vec2(0.0, 7.0),
                vec2(2.0, ROW_HEIGHT - 14.0),
            ),
            CornerRadius::same(2),
            theme::accent(),
        );
    }
    let mark_center = pos2(row.left() + ROW_TEXT_INSET + MARK / 2.0, row.center().y);
    match entry.status {
        EntryStatus::Completed => {
            ui.painter()
                .circle_filled(mark_center, MARK / 2.0 - 0.5, theme::text_faint());
            widgets::paint_icon(
                ui,
                Rect::from_center_size(mark_center, Vec2::splat(10.0)),
                Icon::Check,
                theme::surface(),
            );
        }
        EntryStatus::InProgress => paint_loader(ui, mark_center),
        EntryStatus::Pending => {
            ui.painter().circle_stroke(
                mark_center,
                MARK / 2.0 - 1.0,
                Stroke::new(1.25_f32, theme::border_strong()),
            );
        }
    }

    let font = theme::body(13.0);
    let color = match entry.status {
        EntryStatus::Completed => theme::text_faint(),
        EntryStatus::InProgress => theme::text_strong(),
        EntryStatus::Pending => theme::text_muted(),
    };
    let text_x = row.left() + ROW_TEXT_INSET + MARK + 10.0;
    let max_width = (row.right() - ROW_TEXT_INSET - text_x).max(0.0);
    let galley = ellipsized_line(ui, &entry.content, font, color, max_width);
    let text_y = row.center().y - galley.size().y / 2.0;
    ui.painter()
        .galley(pos2(text_x, text_y), galley.clone(), color);
    if entry.status == EntryStatus::Completed {
        let y = row.center().y + 0.5;
        ui.painter().line_segment(
            [pos2(text_x, y), pos2(text_x + galley.size().x, y)],
            Stroke::new(1.0_f32, theme::text_faint().gamma_multiply(0.62)),
        );
    }
}

fn paint_loader(ui: &Ui, center: Pos2) {
    let radius = 6.25;
    let stroke_width = 1.45;
    ui.painter().circle_stroke(
        center,
        radius,
        Stroke::new(stroke_width, theme::border_strong().gamma_multiply(0.75)),
    );
    let time = ui.input(|input| input.time) as f32;
    let start = time * std::f32::consts::TAU / SPINNER_TURN_SECONDS;
    let sweep = std::f32::consts::TAU * 0.675;
    let points = (0..=28)
        .map(|step| {
            let angle = start + sweep * step as f32 / 28.0;
            center + radius * vec2(angle.cos(), angle.sin())
        })
        .collect::<Vec<_>>();
    ui.painter().add(Shape::line(
        points.clone(),
        Stroke::new(stroke_width, theme::accent()),
    ));
    if let (Some(first), Some(last)) = (points.first(), points.last()) {
        ui.painter()
            .circle_filled(*first, stroke_width / 2.0, theme::accent());
        ui.painter()
            .circle_filled(*last, stroke_width / 2.0, theme::accent());
    }
    ui.ctx().request_repaint_after(ANIMATION_FRAME);
}
