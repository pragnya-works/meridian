mod answer;
mod card;
mod prompt;

use crate::client::{ClientCommand, ClientUpdate};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use answer::render_answer;
use card::{card_header, footer_notice, question_heading, rule};
use egui::{
    Align, Color32, CornerRadius, Frame, Label, Layout, Margin, Rect, RichText, Role, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use meridian_core::domain::{ProviderRequestKind, RuntimeRequest, ThreadState};
use meridian_core::ids::{RuntimeRequestId, ThreadId};
use meridian_core::orchestration::DomainEventKind;
use meridian_core::user_input::{Answers, TextAnswer};
use meridian_server::transport::UserInputResponse;
use prompt::command;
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
        let asker = crate::timeline::asker(state, request);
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
            let card = Frame::new()
                .fill(theme::raised())
                .stroke(Stroke::new(1.0, theme::border_strong()))
                .corner_radius(CornerRadius::same(theme::RADIUS_XL))
                .inner_margin(Margin::ZERO)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 18],
                    blur: 48,
                    spread: 0,
                    color: theme::shadow(96),
                })
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 0.0;
                    card_header(ui, page, page_count, queued, asker);
                    rule(ui);
                    Frame::new()
                        .inner_margin(Margin {
                            left: 16,
                            right: 16,
                            top: 16,
                            bottom: if question.text == TextAnswer::None {
                                14
                            } else {
                                16
                            },
                        })
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add_enabled_ui(allow_edit, |ui| {
                                ScrollArea::vertical()
                                    .id_salt(("question-body", page))
                                    .auto_shrink([false, true])
                                    .max_height(body_height)
                                    .min_scrolled_height(body_height)
                                    .show(ui, |ui| {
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
                                            ui.add_space(10.0);
                                        }
                                        question_heading(ui, question);
                                        let mut answer =
                                            draft.answers.remove(&question.id).unwrap_or_default();
                                        render_answer(ui, question, &mut answer);
                                        if !answer.choices.is_empty() || answer.text.is_some() {
                                            draft.answers.insert(question.id.clone(), answer);
                                        }
                                    });
                            });
                        });
                    rule(ui);
                    Frame::new()
                        .inner_margin(Margin {
                            left: 16,
                            right: 12,
                            top: 8,
                            bottom: 10,
                        })
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 4.0;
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
                                    ui.set_min_height(32.0);
                                    ui.add_space(7.0);
                                    widgets::spinner(ui, 12.0, theme::text_muted());
                                    ui.label(
                                        RichText::new("Sending response…")
                                            .font(theme::body(12.5))
                                            .color(theme::text_muted()),
                                    );
                                } else {
                                    ui.add_enabled_ui(allow_edit, |ui| {
                                        skip = widgets::button(
                                            ui,
                                            ButtonKind::Ghost,
                                            None,
                                            "Skip request",
                                        )
                                        .clicked();
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if page + 1 == page_count {
                                            send = primary_action(
                                                ui,
                                                Some(Icon::Check),
                                                "Send answers",
                                                allow_edit && form.accepts(&draft.answers),
                                            )
                                            .clicked();
                                        } else if primary_action(
                                            ui,
                                            None,
                                            "Next",
                                            allow_edit
                                                && (!question.required
                                                    || draft.answers.contains_key(&question.id)),
                                        )
                                        .clicked()
                                        {
                                            draft.page = page + 1;
                                        }
                                        if page > 0
                                            && ui
                                                .add_enabled_ui(allow_edit, |ui| {
                                                    widgets::button(
                                                        ui,
                                                        ButtonKind::Ghost,
                                                        None,
                                                        "Back",
                                                    )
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
            ui.painter().hline(
                card.response.rect.x_range().shrink(14.0),
                card.response.rect.top() + 1.0,
                Stroke::new(1.0, Color32::from_white_alpha(9)),
            );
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

fn primary_action(
    ui: &mut Ui,
    leading: Option<Icon>,
    label: &str,
    enabled: bool,
) -> egui::Response {
    if enabled {
        return widgets::button(ui, ButtonKind::Primary, leading, label);
    }
    let fg = theme::text_muted().lerp_to_gamma(theme::text_faint(), 0.35);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::medium(13.0), fg);
    let icon_width = if leading.is_some() {
        widgets::ICON_INLINE + 6.0
    } else {
        0.0
    };
    let padding = if leading.is_some() { 10.0 } else { 12.0 };
    let size = vec2(
        (galley.size().x + icon_width + padding + 12.0).ceil(),
        widgets::BUTTON_HEIGHT,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, false, label));
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS),
        theme::primary().gamma_multiply(0.15),
        Stroke::NONE,
        StrokeKind::Inside,
    );
    let mut x = rect.left() + padding;
    if let Some(leading) = leading {
        let icon_rect = Rect::from_center_size(
            pos2(x + widgets::ICON_INLINE / 2.0, rect.center().y),
            vec2(widgets::ICON_INLINE, widgets::ICON_INLINE),
        );
        widgets::paint_icon(ui, icon_rect, leading, fg);
        x += icon_width;
    }
    ui.painter()
        .galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    response
}
