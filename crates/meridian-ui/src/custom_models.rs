use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{Align, Context, Frame, Id, Layout, Modal, RichText, Stroke, Ui};
use meridian_server::custom_models::{CustomModelInput, CustomReasoning, ModelProtocol};

pub(crate) struct CustomModelForm {
    input: CustomModelInput,
    context_tokens: String,
    output_tokens: String,
    openai_effort: String,
    anthropic_effort: String,
    thinking_budgets: String,
    pending: Option<FormAction>,
    focus: bool,
    error: Option<String>,
    test_result: Option<Result<(), String>>,
    saved: Option<String>,
}

pub(crate) struct FormResult {
    pub close: bool,
    pub submit: Option<(FormAction, CustomModelInput)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormAction {
    Save,
    Test,
}

impl Default for CustomModelForm {
    fn default() -> Self {
        Self {
            input: CustomModelInput::default(),
            context_tokens: "32768".into(),
            output_tokens: "4096".into(),
            openai_effort: String::new(),
            anthropic_effort: String::new(),
            thinking_budgets: String::new(),
            pending: None,
            focus: true,
            error: None,
            test_result: None,
            saved: None,
        }
    }
}

impl CustomModelForm {
    fn save_input(&self) -> Result<CustomModelInput, &'static str> {
        fn entries(value: &str) -> impl Iterator<Item = &str> {
            value
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
        }
        let mut input = self.input.clone();
        input.context_tokens = self
            .context_tokens
            .trim()
            .parse()
            .map_err(|_| "Enter whole numbers for both token limits.")?;
        input.output_tokens = self
            .output_tokens
            .trim()
            .parse()
            .map_err(|_| "Enter whole numbers for both token limits.")?;
        let (efforts, budgets) = match input.protocol {
            ModelProtocol::OpenAi => (self.openai_effort.as_str(), ""),
            ModelProtocol::Anthropic => (
                self.anthropic_effort.as_str(),
                self.thinking_budgets.as_str(),
            ),
        };
        input.reasoning = CustomReasoning {
            effort: entries(efforts).map(str::to_owned).collect(),
            budgets: entries(budgets)
                .map(str::parse)
                .collect::<Result<_, _>>()
                .map_err(|_| "Enter thinking budgets as whole numbers separated by commas.")?,
        };
        Ok(input)
    }

    pub fn saved(&mut self, id: String) {
        self.pending = None;
        self.input.api_key.clear();
        self.saved = Some(id);
    }

    pub fn failed(&mut self, message: String) {
        self.pending = None;
        self.error = Some(message);
    }

    pub fn tested(&mut self, result: Result<(), String>) {
        if self.pending == Some(FormAction::Test) {
            self.pending = None;
            self.test_result = Some(result);
        }
    }

    pub fn disconnected(&mut self) {
        match self.pending {
            Some(FormAction::Save) => {
                self.failed("Disconnected before Meridian confirmed the save. Check the agent picker before retrying.".into());
            }
            Some(FormAction::Test) => {
                self.tested(Err("Disconnected before the test finished.".into()));
            }
            None => {}
        }
    }

    pub fn show(&mut self, context: &Context, connected: bool) -> FormResult {
        let modal = Modal::new(Id::unique("custom-model"))
            .frame(
                Frame::new()
                    .fill(theme::RAISED)
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                    .corner_radius(theme::RADIUS_LG)
                    .inner_margin(egui::Margin::same(20)),
            )
            .show(context, |ui| {
                ui.set_width(ui.ctx().content_rect().width().min(512.0) - 40.0);
                let dismiss = ui
                    .horizontal(|ui| {
                        widgets::icon(ui, Icon::Sparkle, 18.0, theme::ACCENT_STRONG);
                        ui.label(RichText::new("Add custom model").font(theme::semibold(18.0)));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_enabled_ui(self.pending.is_none(), |ui| {
                                widgets::icon_button(ui, Icon::Cross, 26.0, "Close custom model")
                            })
                            .inner
                            .clicked()
                        })
                        .inner
                    })
                    .inner;

                if let Some(id) = &self.saved {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!(
                            "{} was saved. Select it in the agent picker.",
                            self.input.name
                        ))
                        .color(theme::TEXT),
                    );
                    ui.label(RichText::new(format!("Custom ID: {id}")).color(theme::TEXT_MUTED));
                    ui.add_space(8.0);
                    return FormResult {
                        close: widgets::button(ui, ButtonKind::Primary, None, "Done").clicked()
                            || dismiss,
                        submit: None,
                    };
                }

                ui.label(
                    RichText::new("Runs through OpenCode on the Meridian host.")
                        .color(theme::TEXT_MUTED),
                );
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .max_height((context.content_rect().height() - 170.0).max(120.0))
                    .show(ui, |ui| {
                        ui.add_enabled_ui(self.pending.is_none(), |ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            label(ui, "API compatibility");
                            let previous_protocol = self.input.protocol;
                            ui.horizontal(|ui| {
                                ui.selectable_value(
                                    &mut self.input.protocol,
                                    ModelProtocol::OpenAi,
                                    "OpenAI compatible",
                                );
                                ui.selectable_value(
                                    &mut self.input.protocol,
                                    ModelProtocol::Anthropic,
                                    "Anthropic compatible",
                                );
                            });
                            ui.add_space(3.0);
                            let name = field(
                                ui,
                                "Display name",
                                &mut self.input.name,
                                "Team coding model",
                                false,
                            );
                            if std::mem::take(&mut self.focus) {
                                name.request_focus();
                            }
                            field(ui, "Custom ID", &mut self.input.id, "team-coder", false);
                            let hint = match self.input.protocol {
                                ModelProtocol::OpenAi => "https://gateway.example.com/v1",
                                ModelProtocol::Anthropic => "https://gateway.example.com",
                            };
                            let endpoint_changed =
                                field(ui, "Endpoint URL", &mut self.input.endpoint, hint, false)
                                    .changed();
                            let model_changed = field(
                                ui,
                                "Upstream model ID",
                                &mut self.input.model,
                                "vendor/model-name",
                                false,
                            )
                            .changed();
                            let key_changed = field(
                                ui,
                                "API key (optional)",
                                &mut self.input.api_key,
                                "Leave blank for a keyless endpoint",
                                true,
                            )
                            .changed();
                            let auth_changed = self.input.protocol == ModelProtocol::Anthropic
                                && ui
                                    .checkbox(
                                        &mut self.input.anthropic_bearer,
                                        "Send key as a bearer token",
                                    )
                                    .changed();
                            if endpoint_changed
                                || model_changed
                                || key_changed
                                || auth_changed
                                || previous_protocol != self.input.protocol
                            {
                                self.test_result = None;
                            }
                            ui.columns(2, |columns| {
                                field(
                                    &mut columns[0],
                                    "Context tokens",
                                    &mut self.context_tokens,
                                    "32768",
                                    false,
                                );
                                field(
                                    &mut columns[1],
                                    "Max output tokens",
                                    &mut self.output_tokens,
                                    "4096",
                                    false,
                                );
                            });
                            egui::CollapsingHeader::new("Reasoning (optional)").show(ui, |ui| {
                                ui.label(RichText::new("Enter the values your endpoint supports, separated by commas. Leave blank to use its default.").color(theme::TEXT_MUTED));
                                match self.input.protocol {
                                    ModelProtocol::OpenAi => {
                                        field(ui, "Reasoning effort IDs", &mut self.openai_effort, "", false);
                                    }
                                    ModelProtocol::Anthropic => {
                                        field(ui, "Adaptive effort IDs", &mut self.anthropic_effort, "", false);
                                        field(ui, "Thinking budgets (tokens)", &mut self.thinking_budgets, "", false);
                                    }
                                }
                            });
                        });
                    });
                if let Some(error) = &self.error {
                    ui.add(egui::Label::new(RichText::new(error).color(theme::DANGER)).wrap());
                } else if !connected {
                    ui.label(
                        RichText::new("Connect to Meridian before testing or saving.")
                            .color(theme::TEXT_MUTED),
                    );
                }
                if let Some(result) = &self.test_result {
                    let (message, color) = match result {
                        Ok(()) => (
                            "Connection works. The model answered the test request.",
                            theme::SUCCESS,
                        ),
                        Err(message) => (message.as_str(), theme::DANGER),
                    };
                    ui.add(egui::Label::new(RichText::new(message).color(color)).wrap());
                }
                ui.add_space(4.0);
                let can_test = connected
                    && self.pending.is_none()
                    && !self.input.endpoint.trim().is_empty()
                    && !self.input.model.trim().is_empty();
                let can_save = can_test
                    && !self.input.name.trim().is_empty()
                    && !self.input.id.trim().is_empty();
                let (save, test) = ui
                    .with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let save = ui
                            .add_enabled_ui(can_save, |ui| {
                                widgets::button(
                                    ui,
                                    ButtonKind::Primary,
                                    None,
                                    if self.pending == Some(FormAction::Save) {
                                        "Saving…"
                                    } else {
                                        "Save model"
                                    },
                                )
                            })
                            .inner
                            .clicked();
                        let test = ui
                            .add_enabled_ui(can_test, |ui| {
                                widgets::button(
                                    ui,
                                    ButtonKind::Ghost,
                                    None,
                                    if self.pending == Some(FormAction::Test) {
                                        "Testing…"
                                    } else {
                                        "Test connection"
                                    },
                                )
                            })
                            .inner
                            .clicked();
                        (save, test)
                    })
                    .inner;
                let submit = if save {
                    match self.save_input() {
                        Ok(input) => {
                            self.error = None;
                            self.pending = Some(FormAction::Save);
                            Some((FormAction::Save, input))
                        }
                        Err(error) => {
                            self.error = Some(error.into());
                            None
                        }
                    }
                } else if test {
                    self.error = None;
                    self.test_result = None;
                    self.pending = Some(FormAction::Test);
                    Some((FormAction::Test, self.input.clone()))
                } else {
                    None
                };
                FormResult {
                    close: dismiss,
                    submit,
                }
            });
        FormResult {
            close: modal.inner.close || (self.pending.is_none() && modal.should_close()),
            submit: modal.inner.submit,
        }
    }
}

fn label(ui: &mut Ui, text: &str) -> egui::Response {
    ui.label(
        RichText::new(text)
            .font(theme::medium(12.0))
            .color(theme::TEXT),
    )
}

fn field(ui: &mut Ui, title: &str, value: &mut String, hint: &str, secret: bool) -> egui::Response {
    let label = label(ui, title);
    let response = widgets::input_bar()
        .show(ui, |ui| {
            ui.add(
                widgets::bar_text(value, hint)
                    .id(label.id.with("value"))
                    .desired_width(f32::INFINITY)
                    .password(secret),
            )
            .labelled_by(label.id)
        })
        .inner;
    ui.add_space(3.0);
    response
}
