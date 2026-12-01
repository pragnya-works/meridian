use crate::client::{ClientCommand, ClientUpdate};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, CornerRadius, Frame, Label, Layout, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui,
};
use meridian_core::domain::{ProviderRequestKind, RuntimeRequest, ThreadState};
use meridian_core::ids::{RuntimeRequestId, ThreadId};
use meridian_core::orchestration::DomainEventKind;
use meridian_core::user_input::{
    Answer, AnswerText, Answers, MAX_ANSWER_CHARS, Question, TextAnswer,
};
use meridian_server::transport::{UserInputResolveInput, UserInputResponse};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Drafts(HashMap<RuntimeRequestId, Draft>);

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
        let mut pending = state.runtime_requests.iter().filter(|request| {
            request.kind == ProviderRequestKind::UserInput && request.resolved_at.is_none()
        });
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
        let progress = format!("{} of {}", page + 1, form.questions.len());
        let mut send = false;
        let mut skip = false;
        let max_body_height = (ui.ctx().content_rect().height() * 0.30).clamp(100.0, 280.0);

        ui.push_id(&request.id, |ui| {
            Frame::new()
                .fill(theme::SURFACE)
                .stroke(Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.45)))
                .corner_radius(CornerRadius::same(theme::RADIUS_LG))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        Frame::new()
                            .fill(theme::ACCENT_WASH)
                            .corner_radius(CornerRadius::same(theme::RADIUS_SM))
                            .inner_margin(Margin::symmetric(7, 3))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("Agent question")
                                        .font(theme::semibold(11.5))
                                        .color(theme::ACCENT_STRONG),
                                )
                            });
                        if form.questions.len() > 1 {
                            ui.label(
                                RichText::new(&progress)
                                    .font(theme::mono(11.5))
                                    .color(theme::TEXT_MUTED),
                            );
                        }
                        if queued > 0 {
                            ui.label(
                                RichText::new(format!("{queued} more waiting"))
                                    .font(theme::body(11.5))
                                    .color(theme::TEXT_MUTED),
                            );
                        }
                    });
                    ui.add_space(5.0);
                    ui.add_enabled_ui(allow_edit, |ui| {
                        ScrollArea::vertical()
                            .id_salt(("question-body", page))
                            .auto_shrink([false, true])
                            .max_height(max_body_height)
                            .min_scrolled_height(max_body_height)
                            .show(ui, |ui| {
                                if page == 0
                                    && let Some(intro) = &form.intro
                                {
                                    ui.add(
                                        Label::new(
                                            RichText::new(intro)
                                                .font(theme::body(12.5))
                                                .color(theme::TEXT_MUTED),
                                        )
                                        .wrap(),
                                    );
                                }
                                if let Some(header) = &question.header {
                                    ui.add(
                                        Label::new(
                                            RichText::new(header)
                                                .font(theme::medium(11.5))
                                                .color(theme::ACCENT_STRONG),
                                        )
                                        .wrap(),
                                    );
                                }
                                ui.add(
                                    Label::new(
                                        RichText::new(&question.prompt)
                                            .font(theme::semibold(16.0))
                                            .color(theme::TEXT_STRONG),
                                    )
                                    .wrap(),
                                );
                                let caption = match (
                                    question.multiple,
                                    question.required,
                                    question.options.is_empty(),
                                ) {
                                    (_, true, true) => "Required",
                                    (_, false, true) => "Optional",
                                    (true, true, _) => "Choose one or more",
                                    (true, false, _) => "Choose any that apply",
                                    (_, true, _) => "Choose one",
                                    _ => "Choose one, or leave blank",
                                };
                                ui.label(
                                    RichText::new(caption)
                                        .font(theme::body(11.5))
                                        .color(theme::TEXT_MUTED),
                                );
                                let mut answer =
                                    draft.answers.remove(&question.id).unwrap_or_default();
                                render_answer(ui, question, &mut answer);
                                if !answer.choices.is_empty() || answer.text.is_some() {
                                    draft.answers.insert(question.id.clone(), answer);
                                }
                            });
                    });
                    if let Some(error) = &draft.error {
                        ui.add(
                            Label::new(
                                RichText::new(error)
                                    .font(theme::body(12.0))
                                    .color(theme::DANGER),
                            )
                            .wrap(),
                        );
                    } else if !connected {
                        ui.label(RichText::new("Reconnect to answer.").color(theme::TEXT_MUTED));
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.set_min_width(ui.available_width());
                        if draft.sending {
                            ui.add(egui::Spinner::new().size(13.0).color(theme::ACCENT));
                            ui.label(RichText::new("Sending response…").color(theme::TEXT_MUTED));
                        } else {
                            ui.add_enabled_ui(allow_edit, |ui| {
                                skip = widgets::button(
                                    ui,
                                    ButtonKind::Secondary,
                                    None,
                                    "Skip request",
                                )
                                .clicked();
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if page + 1 == form.questions.len() {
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
                                    && widgets::button(ui, ButtonKind::Secondary, None, "Back")
                                        .clicked()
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
    for (index, option) in question.options.iter().enumerate() {
        ui.push_id(index, |ui| {
            let selected = answer.choices.contains(&index);
            Frame::new()
                .fill(if selected {
                    theme::ACCENT_WASH
                } else {
                    theme::RAISED
                })
                .stroke(Stroke::new(
                    1.0,
                    if selected {
                        theme::ACCENT.gamma_multiply(0.55)
                    } else {
                        theme::BORDER
                    },
                ))
                .corner_radius(CornerRadius::same(theme::RADIUS_SM))
                .inner_margin(Margin::symmetric(9, 3))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    let text = RichText::new(&option.label)
                        .font(theme::medium(13.0))
                        .color(theme::TEXT_STRONG);
                    let clicked = if question.multiple {
                        let mut checked = selected;
                        ui.checkbox(&mut checked, text).changed()
                    } else {
                        ui.radio(selected, text).clicked()
                    };
                    if clicked {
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
                    if let Some(description) = &option.description {
                        ui.add(
                            Label::new(
                                RichText::new(description)
                                    .font(theme::body(12.0))
                                    .color(theme::TEXT_MUTED),
                            )
                            .wrap(),
                        );
                    }
                });
        });
    }
    if question.text != TextAnswer::None {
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
        let edit = if question.secret {
            TextEdit::singleline(&mut text).password(true)
        } else {
            TextEdit::multiline(&mut text).desired_rows(2)
        };
        let edit = edit
            .id_salt(("answer", &question.id))
            .hint_text(hint)
            .char_limit(MAX_ANSWER_CHARS)
            .desired_width(ui.available_width())
            .font(theme::body(13.0));
        let label = ui.label(
            RichText::new(hint)
                .font(theme::medium(11.5))
                .color(theme::TEXT_MUTED),
        );
        let response = ui.add(edit).labelled_by(label.id);
        if !text.trim().is_empty() {
            if response.changed() && question.text == TextAnswer::Instead {
                answer.choices.clear();
            }
            answer.text = Some(AnswerText(text));
        }
    }
}
