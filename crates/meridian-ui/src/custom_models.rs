use crate::client::ClientCommand;
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{Align, Context, Frame, Id, Layout, Modal, RichText, Stroke, Ui};
use meridian_server::custom_models::{
    CustomModelInput, CustomReasoning, ModelProtocol, SavedCustomModel, UpdateCustomReasoning,
};

pub(crate) type SavedModels = Result<Vec<SavedCustomModel>, String>;

pub(crate) enum ListAction {
    Close,
    Add,
    Edit(SavedCustomModel),
}

pub(crate) fn show_list(
    context: &Context,
    models: Option<&SavedModels>,
    connected: bool,
) -> Option<ListAction> {
    let modal = model_modal("custom-model-list").show(context, |ui| {
        ui.set_width(ui.ctx().content_rect().width().min(440.0) - 40.0);
        if title(ui, "Custom models", true) {
            return Some(ListAction::Close);
        }
        let mut action = None;
        match models {
            None => {
                ui.label(RichText::new("Loading saved models…").color(theme::TEXT_MUTED));
            }
            Some(Err(error)) => {
                ui.label(RichText::new(error).color(theme::DANGER));
            }
            Some(Ok(models)) if models.is_empty() => {
                ui.label(RichText::new("No custom models saved yet.").color(theme::TEXT_MUTED));
            }
            Some(Ok(models)) => {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .max_height((context.content_rect().height() - 180.0).max(100.0))
                    .show(ui, |ui| {
                        for model in models {
                            ui.push_id(&model.id, |ui| {
                                ui.horizontal(|ui| {
                                    let edit = ui
                                        .add_enabled_ui(connected, |ui| {
                                            widgets::button(
                                                ui,
                                                ButtonKind::Ghost,
                                                None,
                                                "Edit reasoning",
                                            )
                                        })
                                        .inner;
                                    if edit
                                        .on_hover_text(format!("Edit reasoning for {}", model.name))
                                        .clicked()
                                    {
                                        action = Some(ListAction::Edit(model.clone()));
                                    }
                                    ui.vertical(|ui| {
                                        widgets::truncated(
                                            ui,
                                            RichText::new(&model.name).color(theme::TEXT),
                                        );
                                        widgets::truncated(
                                            ui,
                                            RichText::new(&model.id).color(theme::TEXT_MUTED),
                                        );
                                    });
                                });
                            });
                        }
                    });
            }
        }
        ui.add_space(8.0);
        if ui
            .add_enabled_ui(connected, |ui| {
                widgets::button(
                    ui,
                    ButtonKind::Primary,
                    Some(Icon::Plus),
                    "Add custom model",
                )
            })
            .inner
            .clicked()
        {
            action = Some(ListAction::Add);
        }
        action
    });
    let close = modal.should_close();
    modal.inner.or(close.then_some(ListAction::Close))
}

pub(crate) struct CustomModelForm {
    editing: bool,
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
    pub submit: Option<ClientCommand>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FormAction {
    Save,
    Test,
}

impl Default for CustomModelForm {
    fn default() -> Self {
        Self {
            editing: false,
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
    pub fn edit(model: SavedCustomModel) -> Self {
        let efforts = model.reasoning.effort.join(", ");
        let mut form = Self {
            editing: true,
            input: CustomModelInput {
                id: model.id,
                name: model.name,
                protocol: model.protocol,
                ..CustomModelInput::default()
            },
            thinking_budgets: model
                .reasoning
                .budgets
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            ..Self::default()
        };
        match model.protocol {
            ModelProtocol::OpenAi => form.openai_effort = efforts,
            ModelProtocol::Anthropic => form.anthropic_effort = efforts,
        }
        form
    }

    fn reasoning_input(&self) -> Result<CustomReasoning, &'static str> {
        fn entries(value: &str) -> impl Iterator<Item = &str> {
            value
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
        }
        let (efforts, budgets) = match self.input.protocol {
            ModelProtocol::OpenAi => (self.openai_effort.as_str(), ""),
            ModelProtocol::Anthropic => (
                self.anthropic_effort.as_str(),
                self.thinking_budgets.as_str(),
            ),
        };
        Ok(CustomReasoning {
            effort: entries(efforts).map(str::to_owned).collect(),
            budgets: entries(budgets)
                .map(str::parse)
                .collect::<Result<_, _>>()
                .map_err(|_| "Enter thinking budgets as whole numbers separated by commas.")?,
        })
    }

    fn save_command(&self) -> Result<ClientCommand, &'static str> {
        let reasoning = self.reasoning_input()?;
        if self.editing {
            return Ok(ClientCommand::UpdateCustomReasoning(
                UpdateCustomReasoning {
                    id: self.input.id.clone(),
                    reasoning,
                },
            ));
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
        input.reasoning = reasoning;
        Ok(ClientCommand::AddCustomModel(input))
    }

    fn reasoning_fields(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Enter the values your endpoint supports, separated by commas. Leave blank to use its default.").color(theme::TEXT_MUTED));
        let effort = match self.input.protocol {
            ModelProtocol::OpenAi => field(
                ui,
                "Reasoning effort IDs",
                &mut self.openai_effort,
                "",
                false,
            ),
            ModelProtocol::Anthropic => {
                let effort = field(
                    ui,
                    "Adaptive effort IDs",
                    &mut self.anthropic_effort,
                    "",
                    false,
                );
                field(
                    ui,
                    "Thinking budgets (tokens)",
                    &mut self.thinking_budgets,
                    "",
                    false,
                );
                effort
            }
        };
        if self.editing && std::mem::take(&mut self.focus) {
            effort.request_focus();
        }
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
                self.failed("Disconnected before Meridian confirmed the save.".into());
            }
            Some(FormAction::Test) => {
                self.tested(Err("Disconnected before the test finished.".into()));
            }
            None => {}
        }
    }

    pub fn show(&mut self, context: &Context, connected: bool) -> FormResult {
        let modal = model_modal(if self.editing {
            "edit-custom-reasoning"
        } else {
            "add-custom-model"
        })
        .show(context, |ui| {
            ui.set_width(ui.ctx().content_rect().width().min(512.0) - 40.0);
            let dismiss = title(
                ui,
                if self.editing {
                    "Edit reasoning"
                } else {
                    "Add custom model"
                },
                self.pending.is_none(),
            );

            if let Some(id) = &self.saved {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "{} {}",
                        self.input.name,
                        if self.editing {
                            "reasoning was saved. Changes apply on the next turn."
                        } else {
                            "was saved. Select it in the agent picker."
                        }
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

            if self.editing {
                ui.label(
                    RichText::new(format!("{} ({})", self.input.name, self.input.id))
                        .color(theme::TEXT),
                );
                ui.add_enabled_ui(self.pending.is_none(), |ui| self.reasoning_fields(ui));
            } else {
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
                            const PROTOCOLS: [(ModelProtocol, &str); 2] = [
                                (ModelProtocol::OpenAi, "OpenAI compatible"),
                                (ModelProtocol::Anthropic, "Anthropic compatible"),
                            ];
                            let current = PROTOCOLS
                                .iter()
                                .position(|(protocol, _)| *protocol == self.input.protocol)
                                .unwrap_or(0);
                            if let Some(index) = widgets::segmented(
                                ui,
                                ui.make_persistent_id("api-compatibility"),
                                &PROTOCOLS.map(|(_, label)| label),
                                current,
                            ) {
                                self.input.protocol = PROTOCOLS[index].0;
                            }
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
                            egui::CollapsingHeader::new("Reasoning (optional)")
                                .show(ui, |ui| self.reasoning_fields(ui));
                        });
                    });
            }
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
            let can_save = connected
                && self.pending.is_none()
                && (self.editing
                    || (can_test
                        && !self.input.name.trim().is_empty()
                        && !self.input.id.trim().is_empty()));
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
                                } else if self.editing {
                                    "Save reasoning"
                                } else {
                                    "Save model"
                                },
                            )
                        })
                        .inner
                        .clicked();
                    let test = !self.editing
                        && ui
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
                match self.save_command() {
                    Ok(command) => {
                        self.error = None;
                        self.pending = Some(FormAction::Save);
                        Some(command)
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
                Some(ClientCommand::TestCustomModel(self.input.clone()))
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

fn model_modal(id: &str) -> Modal {
    Modal::new(Id::unique(id)).frame(
        Frame::new()
            .fill(theme::RAISED)
            .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
            .corner_radius(theme::RADIUS_XL)
            .inner_margin(egui::Margin::same(24))
            .shadow(context_shadow()),
    )
}

fn context_shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 16],
        blur: 48,
        spread: 0,
        color: egui::Color32::from_black_alpha(120),
    }
}

fn title(ui: &mut Ui, title: &str, can_close: bool) -> bool {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        widgets::icon(ui, Icon::Sliders, widgets::ICON_LABEL, theme::TEXT_MUTED);
        ui.label(
            RichText::new(title)
                .font(theme::medium(17.0))
                .color(theme::TEXT_STRONG),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled_ui(can_close, |ui| {
                widgets::icon_button(ui, Icon::Cross, 28.0, "Close custom model")
            })
            .inner
            .clicked()
        })
        .inner
    })
    .inner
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
