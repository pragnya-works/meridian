use super::prompt::prompt_text;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, Color32, CornerRadius, Frame, Label, Layout, Margin, Rect, RichText, Role, Sense,
    Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use meridian_core::user_input::{Question, TextAnswer};
use std::time::Duration;

pub(super) fn card_header(
    ui: &mut Ui,
    page: usize,
    total: usize,
    queued: usize,
    asker: Option<&str>,
) {
    Frame::new()
        .inner_margin(Margin::symmetric(16, 10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_width(ui.available_width());
                ui.set_min_height(26.0);
                ui.spacing_mut().item_spacing.x = 10.0;
                question_badge(ui);
                ui.label(
                    RichText::new("Agent question")
                        .font(theme::semibold(13.0))
                        .color(theme::text_strong()),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    action_pill(ui);
                    if total > 1 {
                        ui.label(
                            RichText::new(format!("{} of {total}", page + 1))
                                .font(theme::mono(11.0))
                                .color(theme::text_muted()),
                        );
                        let (track, _) = ui.allocate_exact_size(vec2(36.0, 3.0), Sense::hover());
                        ui.painter().rect_filled(track, 2.0, theme::border_strong());
                        let filled = Rect::from_min_size(
                            track.min,
                            vec2(
                                track.width() * (page + 1) as f32 / total as f32,
                                track.height(),
                            ),
                        );
                        ui.painter().rect_filled(filled, 2.0, theme::accent());
                    }
                    if queued > 0 {
                        ui.label(
                            RichText::new(format!("{queued} more waiting"))
                                .font(theme::body(11.5))
                                .color(theme::text_muted()),
                        );
                    }
                    if let Some(asker) = asker {
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            crate::timeline::asker_label(ui, asker);
                        });
                    }
                });
            });
        });
}

fn question_badge(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS),
        theme::accent_wash().lerp_to_gamma(theme::accent(), 0.10),
        Stroke::new(1.0, theme::accent().gamma_multiply(0.24)),
        StrokeKind::Inside,
    );
    widgets::paint_icon(
        ui,
        Rect::from_center_size(rect.center(), vec2(15.0, 15.0)),
        Icon::Question,
        theme::accent_strong(),
    );
}

fn action_pill(ui: &mut Ui) {
    let label = "Action needed";
    let color = theme::accent_strong().lerp_to_gamma(Color32::WHITE, 0.18);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::medium(11.0), color);
    let size = vec2((galley.size().x + 30.0).ceil(), 24.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), label));
    ui.painter().rect(
        rect,
        CornerRadius::same(12),
        theme::accent().gamma_multiply(0.065),
        Stroke::new(1.0, theme::accent().gamma_multiply(0.16)),
        StrokeKind::Inside,
    );
    let dot = pos2(rect.left() + 11.0, rect.center().y);
    widgets::paint_status_dot(ui, dot, theme::accent_strong(), true);
    ui.painter().galley(
        pos2(rect.left() + 21.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    ui.ctx().request_repaint_after(Duration::from_millis(66));
}

pub(super) fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, theme::border()),
    );
}

pub(super) fn footer_notice(ui: &mut Ui, text: &str, color: Color32) {
    ui.horizontal_top(|ui| {
        widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, color);
        ui.add(Label::new(RichText::new(text).font(theme::body(12.0)).color(color)).wrap());
    });
}

pub(super) fn question_heading(ui: &mut Ui, question: &Question) {
    if let Some(header) = &question.header {
        metadata_chip(ui, header);
        ui.add_space(10.0);
    }
    let (context, ask) = split_final_ask(&question.prompt);
    if let Some(ask) = ask {
        prompt_text(ui, context, theme::body(14.0), theme::text());
        ui.add_space(8.0);
        prompt_text(ui, ask, theme::medium(15.0), theme::text_strong());
    } else {
        let prompt = question.prompt.trim();
        let long = prompt.chars().count() > 140;
        let (font, color) = if long {
            (theme::body(14.0), theme::text())
        } else {
            (theme::medium(15.0), theme::text_strong())
        };
        prompt_text(ui, prompt, font, color);
    }
    let hint = match (
        question.multiple,
        question.required,
        question.options.is_empty(),
        question.text,
    ) {
        (_, _, true, _) => None,
        (true, true, false, _) => Some("Select one or more"),
        (true, false, false, _) => Some("Select any that apply"),
        (false, true, false, TextAnswer::Alongside) => {
            Some("Select an option, or write your own answer")
        }
        (false, true, false, TextAnswer::Instead) => Some("Select or enter an answer"),
        (false, true, false, _) => Some("Select one option"),
        _ => None,
    };
    if let Some(hint) = hint {
        ui.add_space(8.0);
        ui.label(
            RichText::new(hint)
                .font(theme::body(12.0))
                .color(theme::text_muted()),
        );
    }
    ui.add_space(8.0);
}

fn metadata_chip(ui: &mut Ui, text: &str) {
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), theme::medium(11.0), theme::text_muted());
    let (rect, response) =
        ui.allocate_exact_size(vec2(galley.size().x + 14.0, 22.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), text));
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS_SM),
        theme::code().gamma_multiply(0.32),
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        pos2(rect.left() + 7.0, rect.center().y - galley.size().y / 2.0),
        galley,
        theme::text_muted(),
    );
}

fn split_final_ask(prompt: &str) -> (&str, Option<&str>) {
    let prompt = prompt.trim();
    if prompt.len() < 180 || !prompt.ends_with('?') {
        return (prompt, None);
    }
    let start = [". ", "! ", "? ", "\n"]
        .into_iter()
        .filter_map(|marker| prompt.rfind(marker).map(|index| index + marker.len()))
        .max()
        .unwrap_or(0);
    let ask = prompt.get(start..).unwrap_or(prompt).trim();
    if start > 0 && ask.len() <= 180 {
        (prompt[..start].trim_end(), Some(ask))
    } else {
        (prompt, None)
    }
}
