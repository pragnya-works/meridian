use crate::client::{ClientCommand, ClientUpdate};
use crate::emoji::cluster::{Editable, Field};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Label, Layout, Margin, Rect, RichText,
    Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use meridian_core::domain::{ProviderRequestKind, RuntimeRequest, ThreadState};
use meridian_core::ids::{RuntimeRequestId, ThreadId};
use meridian_core::orchestration::DomainEventKind;
use meridian_core::user_input::{
    Answer, AnswerText, Answers, MAX_ANSWER_CHARS, Question, QuestionOption, TextAnswer,
};
use meridian_server::transport::{UserInputResolveInput, UserInputResponse};
use std::collections::HashMap;
use std::time::Duration;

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
                                // The bottom panel measures against its previous height.
                                // Let the body claim its own limit, then shrink to fit short pages.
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

fn card_header(ui: &mut Ui, page: usize, total: usize, queued: usize, asker: Option<&str>) {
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

fn prompt_job(source: &str, font: egui::FontId, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut plain = egui::TextFormat::simple(font.clone(), color);
    plain.line_height = Some(21.0);
    let mut code = egui::TextFormat::simple(
        theme::mono((font.size * 0.86).round()),
        theme::text_strong(),
    );
    code.line_height = Some(21.0);
    let mut rest = source;
    while let Some(open) = rest.find('`') {
        if open > 0 {
            job.append(&rest[..open], 0.0, plain.clone());
        }
        let after = &rest[open + 1..];
        if let Some(close) = after.find('`') {
            job.append(&after[..close], 0.0, code.clone());
            rest = &after[close + 1..];
        } else {
            job.append(&rest[open..], 0.0, plain.clone());
            rest = "";
            break;
        }
    }
    if !rest.is_empty() {
        job.append(rest, 0.0, plain);
    }
    job
}

fn prompt_text(ui: &mut Ui, source: &str, font: egui::FontId, color: Color32) {
    let mut job = prompt_job(source, font.clone(), color);
    job.wrap.max_width = ui.available_width();
    let galley = ui.painter().layout_job(job);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), source));
    paint_inline_code_backgrounds(ui, &galley, rect.min, font.size);
    ui.painter().galley(rect.min, galley, color);
}

fn paint_inline_code_backgrounds(
    ui: &Ui,
    galley: &egui::Galley,
    origin: egui::Pos2,
    plain_size: f32,
) {
    // The prompt only mixes the plain face with smaller inline-code faces.
    // Group those smaller glyphs so each wrapped fragment gets one rounded chip.
    let code_height = plain_size * 1.2;
    for row in &galley.rows {
        let mut fragment: Option<Rect> = None;
        for glyph in &row.glyphs {
            if glyph.font_height <= code_height {
                let local = glyph.logical_rect().translate(row.pos.to_vec2());
                fragment = Some(fragment.map_or(local, |rect| rect.union(local)));
            } else if let Some(local) = fragment.take() {
                paint_code_fragment(ui, local, origin);
            }
        }
        if let Some(local) = fragment {
            paint_code_fragment(ui, local, origin);
        }
    }
}

fn paint_code_fragment(ui: &Ui, local: Rect, origin: egui::Pos2) {
    let rect = local.translate(origin.to_vec2()).expand2(vec2(4.0, 2.0));
    ui.painter().rect(
        rect,
        CornerRadius::same(5),
        theme::code().gamma_multiply(0.48),
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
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

fn render_answer(ui: &mut Ui, question: &Question, answer: &mut Answer) {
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
