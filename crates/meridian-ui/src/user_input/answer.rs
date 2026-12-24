use crate::emoji::cluster::{Editable, Field};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Layout, Margin, Rect, RichText, Role,
    Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use meridian_core::user_input::{
    Answer, AnswerText, MAX_ANSWER_CHARS, Question, QuestionOption, TextAnswer,
};

pub(super) fn render_answer(ui: &mut Ui, question: &Question, answer: &mut Answer) {
    if !question.options.is_empty() {
        ui.spacing_mut().item_spacing.y = 6.0;
        for (index, option) in question.options.iter().enumerate() {
            let selected = answer.choices.contains(&index);
            if choice_row(ui, option, question.multiple, selected) {
                if selected {
                    answer.choices.retain(|choice| *choice != index);
                } else {
                    if !question.multiple {
                        answer.choices.clear();
                    }
                    answer.choices.push(index);
                    answer.choices.sort_unstable();
                    if question.text == TextAnswer::Instead {
                        answer.text = None;
                    }
                }
            }
        }
    }
    if question.text != TextAnswer::None {
        ui.add_space(if question.options.is_empty() {
            8.0
        } else {
            12.0
        });
        let mut text = answer.text.take().map(|text| text.0).unwrap_or_default();
        let (label, note) = match (question.secret, question.options.is_empty(), question.text) {
            (true, _, _) => (
                "Private answer",
                Some("Sent to the agent, kept out of the transcript"),
            ),
            (_, true, _) => (
                "Write your answer",
                Some("Include any constraints the agent should follow"),
            ),
            (_, _, TextAnswer::Alongside) => (
                "Custom answer or note",
                Some("Optional when a choice is selected"),
            ),
            _ => ("Write your own answer", None),
        };
        let label = input_label(ui, label, note);
        let response = answer_field(ui, question, &mut text, label.id);
        reveal_focus(ui, &response);
        if !text.trim().is_empty() {
            if response.changed() && question.text == TextAnswer::Instead {
                answer.choices.clear();
            }
            answer.text = Some(AnswerText(text));
        }
    }
}

fn input_label(ui: &mut Ui, text: &str, note: Option<&str>) -> egui::Response {
    ui.horizontal(|ui| {
        ui.set_min_width(ui.available_width());
        ui.set_min_height(18.0);
        let label = ui.label(
            RichText::new(text)
                .font(theme::medium(12.0))
                .color(theme::text_strong()),
        );
        if let Some(note) = note {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(note)
                        .font(theme::body(11.0))
                        .color(theme::text_muted()),
                );
            });
        }
        label
    })
    .inner
}

fn answer_field(
    ui: &mut Ui,
    question: &Question,
    text: &mut String,
    label_id: egui::Id,
) -> egui::Response {
    let rows = if question.secret || !question.options.is_empty() {
        1
    } else {
        3
    };
    let hint = if question.secret {
        "Private answer"
    } else {
        "Write here…"
    };
    let mut buffer = Editable(text);
    let editor = if question.secret {
        TextEdit::singleline(&mut buffer).password(true)
    } else {
        TextEdit::multiline(&mut buffer).desired_rows(rows)
    };
    let singleline = rows == 1;
    let editor = editor
        .id_salt(("answer", &question.id))
        .frame(Frame::NONE)
        .hint_text(RichText::new(hint).color(theme::text_faint()))
        .char_limit(MAX_ANSWER_CHARS)
        .desired_width(f32::INFINITY)
        .margin(Margin::ZERO)
        .background_color(Color32::TRANSPARENT)
        .text_color(theme::text_strong())
        .font(theme::body(13.0))
        .align(if singleline {
            Align2::LEFT_CENTER
        } else {
            Align2::LEFT_TOP
        })
        .min_size(vec2(0.0, if singleline { 38.0 } else { 58.0 }));

    let mut prepared = Frame::new()
        .fill(theme::code().gamma_multiply(0.42))
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS_MD))
        .inner_margin(Margin {
            left: 11,
            right: 11,
            top: if singleline { 0 } else { 9 },
            bottom: if singleline { 0 } else { 9 },
        })
        .begin(ui);
    let response = if singleline {
        prepared
            .content_ui
            .horizontal(|ui| {
                ui.set_min_width(ui.available_width());
                if question.secret {
                    ui.spacing_mut().item_spacing.x = 9.0;
                    widgets::icon(ui, Icon::LockKeyhole, 15.0, theme::text_muted());
                }
                ui.add(Field(editor))
            })
            .inner
    } else {
        prepared.content_ui.add(Field(editor))
    }
    .labelled_by(label_id);
    if response.has_focus() {
        prepared.frame.fill = theme::code().gamma_multiply(0.58);
        prepared.frame.stroke = Stroke::new(1.0, theme::accent().gamma_multiply(0.62));
    }
    let frame = prepared.end(ui);
    ui.painter().hline(
        frame.rect.x_range().shrink(8.0),
        frame.rect.top() + 1.0,
        Stroke::new(1.0, Color32::from_black_alpha(24)),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            frame.rect.expand(2.0),
            CornerRadius::same(theme::RADIUS_MD),
            Stroke::new(3.0, theme::accent().gamma_multiply(0.10)),
            StrokeKind::Outside,
        );
    }
    response
}

fn choice_row(ui: &mut Ui, option: &QuestionOption, multiple: bool, selected: bool) -> bool {
    let width = ui.available_width();
    let text_width = (width - 48.0).max(1.0);
    let title = ui.painter().layout(
        option.label.clone(),
        theme::medium(13.0),
        theme::text_strong(),
        text_width,
    );
    let description = option.description.as_ref().map(|text| {
        ui.painter().layout(
            text.clone(),
            theme::body(12.0),
            theme::text_faint(),
            text_width,
        )
    });
    let text_height = title.size().y + description.as_ref().map_or(0.0, |text| 1.0 + text.size().y);
    let (rect, row) =
        ui.allocate_exact_size(vec2(width, (text_height + 12.0).max(40.0)), Sense::click());
    reveal_focus(ui, &row);
    let role = if multiple {
        Role::CheckBox
    } else {
        Role::RadioButton
    };
    row.widget_info(|| WidgetInfo::selected(role, row.enabled(), selected, &option.label));
    if let Some(description) = &option.description {
        ui.ctx()
            .accesskit_node_builder(row.id, |node| node.set_description(description));
    }
    if row.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let hover = widgets::ease(ui, row.id.with("hover"), row.hovered());
    let selected_ease = widgets::ease(ui, row.id.with("selected"), selected);
    let mut fill = theme::code()
        .gamma_multiply(0.30)
        .lerp_to_gamma(theme::surface_hover(), hover);
    fill = fill.lerp_to_gamma(theme::accent().gamma_multiply(0.085), selected_ease);
    if selected && row.hovered() {
        fill = fill.lerp_to_gamma(theme::accent(), 0.05);
    }
    let border = theme::border().lerp_to_gamma(theme::border_strong(), hover);
    let border = border.lerp_to_gamma(theme::accent(), selected_ease * 0.54);
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS_MD),
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    if row.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(theme::RADIUS_MD),
            Stroke::new(1.0, theme::accent_strong()),
            StrokeKind::Inside,
        );
    }
    let center = pos2(rect.left() + 19.0, rect.center().y);
    let mark = if selected {
        theme::accent_strong()
    } else {
        theme::text_faint().gamma_multiply(0.85)
    };
    if multiple {
        let box_rect = Rect::from_center_size(center, vec2(16.0, 16.0));
        ui.painter().rect(
            box_rect,
            CornerRadius::same(4),
            theme::code().gamma_multiply(0.36),
            Stroke::new(1.0, mark),
            StrokeKind::Inside,
        );
        if selected {
            widgets::paint_icon(ui, box_rect.shrink(2.0), Icon::Check, mark);
        }
    } else {
        if selected {
            ui.painter()
                .circle_filled(center, 10.0, theme::accent().gamma_multiply(0.10));
        }
        ui.painter().circle(
            center,
            8.0,
            theme::code().gamma_multiply(0.36),
            Stroke::new(1.0, mark),
        );
        if selected {
            ui.painter().circle_filled(center, 4.0, mark);
        }
    }
    let text_pos = pos2(rect.left() + 37.0, rect.center().y - text_height / 2.0);
    if let Some(description) = description {
        ui.painter().galley(
            text_pos + vec2(0.0, title.size().y + 1.0),
            description,
            theme::text_muted(),
        );
    }
    ui.painter().galley(text_pos, title, theme::text_strong());
    row.clicked()
}

fn reveal_focus(ui: &Ui, response: &egui::Response) {
    if response.gained_focus() && !ui.clip_rect().contains_rect(response.rect) {
        response.scroll_to_me(None);
    }
}
