use crate::client::{ClientCommand, ClientUpdate};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, Frame, Label, Layout, Margin, Rect, RichText, Role,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use meridian_core::domain::{ProviderRequestKind, RuntimeRequest, ThreadState};
use meridian_core::ids::{RuntimeRequestId, ThreadId};
use meridian_core::orchestration::DomainEventKind;
use meridian_core::user_input::{
    Answer, AnswerText, Answers, MAX_ANSWER_CHARS, Question, QuestionOption, TextAnswer,
};
use meridian_server::transport::{UserInputResolveInput, UserInputResponse};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Drafts(HashMap<RuntimeRequestId, Draft>);

pub(crate) fn is_pending(request: &RuntimeRequest) -> bool {
    request.kind == ProviderRequestKind::UserInput && request.resolved_at.is_none()
}

struct Draft {
    thread_id: ThreadId,
    page: usize,
    answers: Answers,
    sending: bool,
    error: Option<String>,
}

impl Drafts {
    pub fn observe(&mut self, update: &ClientUpdate) {
        match update {
            ClientUpdate::Events(events) => {
                for event in events {
                    if let DomainEventKind::RuntimeRequestUpdated { request } = &event.event.kind
                        && request.resolved_at.is_some()
                    {
                        self.0.remove(&request.id);
                    }
                }
            }
            ClientUpdate::ThreadState {
                thread_id, state, ..
            } => {
                self.0.retain(|id, draft| {
                    &draft.thread_id != thread_id
                        || state
                            .runtime_requests
                            .iter()
                            .any(|request| &request.id == id && request.resolved_at.is_none())
                });
            }
            ClientUpdate::UserInputResolved { request_id, result } => {
                if let Some(draft) = self.0.get_mut(request_id) {
                    match result {
                        Ok(()) => draft.answers.clear(),
                        Err(error) => {
                            draft.sending = false;
                            draft.error = Some(error.clone());
                        }
                    }
                }
            }
            ClientUpdate::Disconnected => {
                for draft in self.0.values_mut() {
                    if std::mem::take(&mut draft.sending) {
                        draft.error = Some(
                            "Delivery could not be confirmed. Reconnect to check this question."
                                .into(),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        state: &ThreadState,
        connected: bool,
    ) -> Option<ClientCommand> {
        let mut pending = state
            .runtime_requests
            .iter()
            .filter(|request| is_pending(request));
        let request = pending.next()?;
        let queued = pending.count();
        let form = request.question_form().filter(|form| form.is_valid())?;
        let draft = self.0.entry(request.id.clone()).or_insert_with(|| Draft {
            thread_id: request.thread_id.clone(),
            page: 0,
            answers: Answers::new(),
            sending: false,
            error: None,
        });
        let page = draft.page.min(form.questions.len() - 1);
        let question = &form.questions[page];
        let allow_edit = connected && !draft.sending;
        let page_count = form.questions.len();
        let mut send = false;
        let mut skip = false;
        let body_height = (ui.ctx().content_rect().height() * 0.36 + 16.0).clamp(120.0, 304.0);
        let intro = form.intro.as_deref().filter(|intro| {
            let intro = intro.trim();
            !intro.eq_ignore_ascii_case("question") && !intro.eq_ignore_ascii_case("questions")
        });

        ui.push_id(&request.id, |ui| {
            Frame::new()
                .fill(theme::surface())
                .stroke(Stroke::new(1.0, theme::border_strong()))
                .corner_radius(CornerRadius::same(theme::RADIUS_LG))
                .inner_margin(Margin::symmetric(15, 10))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 4.0;
                    card_header(ui, page, page_count, queued);
                    rule(ui);
                    ui.add_enabled_ui(allow_edit, |ui| {
                        // The bottom panel measures against its previous height.
                        // Let the body claim its own limit, then shrink to fit short pages.
                        ScrollArea::vertical()
                            .id_salt(("question-body", page))
                            .auto_shrink([false, true])
                            .max_height(body_height)
                            .min_scrolled_height(body_height)
                            .show(ui, |ui| {
                                ui.add_space(3.0);
                                if page == 0
                                    && let Some(intro) = intro
                                {
                                    ui.add(
                                        Label::new(
                                            RichText::new(intro)
                                                .font(theme::body(13.0))
                                                .color(theme::text_muted()),
                                        )
                                        .wrap(),
                                    );
                                    ui.add_space(4.0);
                                }
                                question_heading(ui, question);
                                let mut answer =
                                    draft.answers.remove(&question.id).unwrap_or_default();
                                render_answer(ui, question, &mut answer);
                                if !answer.choices.is_empty() || answer.text.is_some() {
                                    draft.answers.insert(question.id.clone(), answer);
                                }
                                ui.add_space(3.0);
                            });
                    });
                    rule(ui);
                    if let Some(error) = draft.error.as_deref() {
                        footer_notice(ui, error, theme::danger());
                    } else if !connected {
                        footer_notice(ui, "Reconnect to answer.", theme::text_muted());
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.set_min_width(ui.available_width());
                        if draft.sending {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            ui.set_min_height(30.0);
                            ui.add_space(7.0);
                            widgets::spinner(ui, 12.0, theme::text_muted());
                            ui.label(
                                RichText::new("Sending response…")
                                    .font(theme::body(12.5))
                                    .color(theme::text_muted()),
                            );
                        } else {
                            ui.add_enabled_ui(allow_edit, |ui| {
                                skip = widgets::button(ui, ButtonKind::Ghost, None, "Skip request")
                                    .clicked();
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if page + 1 == page_count {
                                    send = ui
                                        .add_enabled_ui(
                                            allow_edit && form.accepts(&draft.answers),
                                            |ui| {
                                                widgets::button(
                                                    ui,
                                                    ButtonKind::Primary,
                                                    Some(Icon::Check),
                                                    "Send answers",
                                                )
                                                .clicked()
                                            },
                                        )
                                        .inner;
                                } else if ui
                                    .add_enabled_ui(
                                        allow_edit
                                            && (!question.required
                                                || draft.answers.contains_key(&question.id)),
                                        |ui| {
                                            widgets::button(ui, ButtonKind::Primary, None, "Next")
                                                .clicked()
                                        },
                                    )
                                    .inner
                                {
                                    draft.page = page + 1;
                                }
                                if page > 0
                                    && ui
                                        .add_enabled_ui(allow_edit, |ui| {
                                            widgets::button(ui, ButtonKind::Ghost, None, "Back")
                                                .clicked()
                                        })
                                        .inner
                                {
                                    draft.page = page - 1;
                                }
                            });
                        }
                    });
                });
        });
        if !skip && !send {
            return None;
        }
        draft.sending = true;
        draft.error = None;
        let secret = send
            && form
                .questions
                .iter()
                .any(|question| question.secret && draft.answers.contains_key(&question.id));
        Some(command(
            request,
            if send {
                UserInputResponse::Answer {
                    answers: draft.answers.clone(),
                }
            } else {
                UserInputResponse::Skip
            },
            secret,
        ))
    }
}

fn card_header(ui: &mut Ui, page: usize, total: usize, queued: usize) {
    ui.horizontal(|ui| {
        ui.set_min_height(21.0);
        widgets::icon(
            ui,
            Icon::Question,
            widgets::ICON_INLINE,
            theme::accent_strong(),
        );
        ui.label(
            RichText::new("Agent question")
                .font(theme::medium(12.5))
                .color(theme::text()),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if total > 1 {
                ui.label(
                    RichText::new(format!("{} of {total}", page + 1))
                        .font(theme::mono(11.0))
                        .color(theme::text_muted()),
                );
                let (track, _) = ui.allocate_exact_size(vec2(44.0, 3.0), Sense::hover());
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
        });
    });
}

fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, theme::border()),
    );
}

fn footer_notice(ui: &mut Ui, text: &str, color: Color32) {
    ui.horizontal_top(|ui| {
        widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, color);
        ui.add(Label::new(RichText::new(text).font(theme::body(12.0)).color(color)).wrap());
    });
}

fn question_heading(ui: &mut Ui, question: &Question) {
    if let Some(header) = &question.header {
        ui.add(
            Label::new(
                RichText::new(header)
                    .font(theme::medium(11.5))
                    .color(theme::text_muted()),
            )
            .wrap(),
        );
    }
    ui.add(
        Label::new(
            RichText::new(&question.prompt)
                .font(theme::medium(17.0))
                .color(theme::text_strong()),
        )
        .wrap(),
    );
    let hint = match (
        question.multiple,
        question.required,
        question.options.is_empty(),
    ) {
        (true, true, false) => Some("Select one or more"),
        (true, false, false) => Some("Select any that apply"),
        (false, true, false) if question.text != TextAnswer::None => {
            Some("Select or enter an answer")
        }
        (false, true, false) => Some("Select one"),
        (_, true, true) => Some("Required"),
        _ => None,
    };
    if let Some(hint) = hint {
        ui.label(
            RichText::new(hint)
                .font(theme::body(12.0))
                .color(theme::text_muted()),
        );
    }
    ui.add_space(4.0);
}

fn command(request: &RuntimeRequest, response: UserInputResponse, secret: bool) -> ClientCommand {
    ClientCommand::ResolveUserInput {
        input: UserInputResolveInput {
            thread_id: request.thread_id.clone(),
            request_id: request.id.clone(),
            response,
        },
        secret,
    }
}

fn render_answer(ui: &mut Ui, question: &Question, answer: &mut Answer) {
    if !question.options.is_empty() {
        Frame::new()
            .fill(theme::code())
            .stroke(Stroke::new(1.0, theme::border()))
            .corner_radius(CornerRadius::same(theme::RADIUS))
            .inner_margin(Margin::same(2))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (index, option) in question.options.iter().enumerate() {
                    if index > 0 {
                        rule(ui);
                    }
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
            });
    }
    if question.text != TextAnswer::None {
        if !question.options.is_empty() {
            ui.add_space(3.0);
        }
        let mut text = answer.text.take().map(|text| text.0).unwrap_or_default();
        let hint = match (
            question.secret,
            question.options.is_empty(),
            question.text,
            question.multiple,
        ) {
            (true, _, _, _) => "Enter a private answer",
            (_, true, _, _) => "Type your answer",
            (_, _, TextAnswer::Alongside, false) => "Other answer or note (optional)",
            (_, _, TextAnswer::Alongside, true) => "Add a custom answer (optional)",
            _ => "Or type your own answer",
        };
        let editor = if question.secret {
            TextEdit::singleline(&mut text).password(true)
        } else {
            TextEdit::multiline(&mut text).desired_rows(if question.options.is_empty() {
                2
            } else {
                1
            })
        };
        let editor = editor
            .id_salt(("answer", &question.id))
            .hint_text(
                RichText::new(if question.secret {
                    "Private answer"
                } else {
                    "Write here…"
                })
                .color(theme::text_muted()),
            )
            .char_limit(MAX_ANSWER_CHARS)
            .desired_width(ui.available_width())
            .margin(Margin::symmetric(10, 6))
            .background_color(theme::code())
            .font(theme::body(13.0));
        let label = ui
            .horizontal(|ui| {
                if question.secret {
                    widgets::icon(ui, Icon::Shield, widgets::ICON_INLINE, theme::text_muted());
                }
                ui.label(
                    RichText::new(hint)
                        .font(theme::medium(11.5))
                        .color(theme::text_muted()),
                )
            })
            .inner;
        let response = ui.add(editor).labelled_by(label.id);
        reveal_focus(ui, &response);
        if !text.trim().is_empty() {
            if response.changed() && question.text == TextAnswer::Instead {
                answer.choices.clear();
            }
            answer.text = Some(AnswerText(text));
        }
    }
}

fn choice_row(ui: &mut Ui, option: &QuestionOption, multiple: bool, selected: bool) -> bool {
    let width = ui.available_width();
    let text_width = (width - 45.0).max(1.0);
    let title = ui.painter().layout(
        option.label.clone(),
        theme::medium(13.5),
        theme::text_strong(),
        text_width,
    );
    let description = option.description.as_ref().map(|text| {
        ui.painter().layout(
            text.clone(),
            theme::body(12.0),
            theme::text_muted(),
            text_width,
        )
    });
    let text_height = title.size().y + description.as_ref().map_or(0.0, |text| 1.0 + text.size().y);
    let (rect, row) =
        ui.allocate_exact_size(vec2(width, (text_height + 10.0).max(33.0)), Sense::click());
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
    let fill = if selected && row.hovered() {
        theme::accent_wash().lerp_to_gamma(theme::accent(), 0.08)
    } else if selected {
        theme::accent_wash()
    } else if row.hovered() || row.is_pointer_button_down_on() {
        theme::surface_hover()
    } else {
        Color32::TRANSPARENT
    };
    let outline = if row.has_focus() {
        Stroke::new(1.0, theme::accent_strong())
    } else {
        Stroke::NONE
    };
    ui.painter()
        .rect(rect, theme::RADIUS_SM, fill, outline, StrokeKind::Inside);
    let center = pos2(rect.left() + 18.0, rect.center().y);
    let mark = if selected {
        theme::accent_strong()
    } else {
        theme::text_faint()
    };
    if multiple {
        let box_rect = Rect::from_center_size(center, vec2(13.0, 13.0));
        ui.painter()
            .rect_stroke(box_rect, 3.0, Stroke::new(1.0, mark), StrokeKind::Inside);
        if selected {
            widgets::paint_icon(ui, box_rect.shrink(1.0), Icon::Check, mark);
        }
    } else {
        ui.painter()
            .circle_stroke(center, 6.5, Stroke::new(1.0, mark));
        if selected {
            ui.painter().circle_filled(center, 3.0, mark);
        }
    }
    let text_pos = pos2(rect.left() + 34.0, rect.center().y - text_height / 2.0);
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
