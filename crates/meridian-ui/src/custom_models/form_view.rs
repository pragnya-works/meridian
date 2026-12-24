use super::{CustomModelForm, FormAction, FormResult};
use crate::emoji::cluster::{Editable, Field};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{Align, Context, Layout, RichText, Ui};
use meridian_server::custom_models::ModelProtocol;

impl CustomModelForm {
    fn reasoning_fields(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Enter the values your endpoint supports, separated by commas. Leave blank to use its default.").color(theme::text_muted()));
        match self.settings.protocol {
            ModelProtocol::OpenAi => {
                field(
                    ui,
                    "Reasoning effort IDs",
                    &mut self.openai_effort,
                    "",
                    false,
                );
            }
            ModelProtocol::Anthropic => {
                field(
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
            }
        }
    }

    fn id_field(&mut self, ui: &mut Ui) {
        if self.editing.is_none() {
            field(ui, "Custom ID", &mut self.id, "team-coder", false);
            return;
        }
        ui.add_enabled_ui(false, |ui| {
            let mut id = self.id.clone();
            field(ui, "Custom ID", &mut id, "", false);
        });
        hint(ui, "Threads use this ID, so it can't change.");
    }

    fn key_field(&mut self, ui: &mut Ui) -> bool {
        let Some(editing) = &mut self.editing else {
            return field(
                ui,
                "API key (optional)",
                &mut self.api_key,
                "Leave blank for a keyless endpoint",
                true,
            )
            .changed();
        };
        if !editing.has_api_key {
            return field(
                ui,
                "API key (optional)",
                &mut self.api_key,
                "Leave blank to keep the endpoint keyless",
                true,
            )
            .changed();
        }
        let mut changed = false;
        if !editing.remove_key {
            changed |= field(
                ui,
                "API key",
                &mut self.api_key,
                "Saved key is kept. Enter a new key to replace it.",
                true,
            )
            .changed();
        }
        if ui
            .checkbox(&mut editing.remove_key, "Remove the saved key")
            .changed()
        {
            self.api_key.clear();
            changed = true;
        }
        if editing.remove_key {
            hint(ui, "The endpoint will be called without a key.");
        }
        changed
    }

    pub fn saved(&mut self, id: String) {
        self.pending = None;
        self.api_key.clear();
        self.saved = Some(id);
    }

    fn fields(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 4.0;
        label(ui, "API compatibility");
        let previous_protocol = self.settings.protocol;
        const PROTOCOLS: [(ModelProtocol, &str); 2] = [
            (ModelProtocol::OpenAi, "OpenAI compatible"),
            (ModelProtocol::Anthropic, "Anthropic compatible"),
        ];
        let current = PROTOCOLS
            .iter()
            .position(|(protocol, _)| *protocol == self.settings.protocol)
            .unwrap_or(0);
        if let Some(index) = widgets::segmented(
            ui,
            ui.make_persistent_id("api-compatibility"),
            &PROTOCOLS.map(|(_, label)| label),
            current,
        ) {
            self.settings.protocol = PROTOCOLS[index].0;
        }
        ui.add_space(3.0);
        let name = field(
            ui,
            "Display name",
            &mut self.settings.name,
            "Team coding model",
            false,
        );
        if std::mem::take(&mut self.focus) {
            name.request_focus();
        }
        self.id_field(ui);
        let hint = match self.settings.protocol {
            ModelProtocol::OpenAi => "https://gateway.example.com/v1",
            ModelProtocol::Anthropic => "https://gateway.example.com",
        };
        let endpoint_changed =
            field(ui, "Endpoint URL", &mut self.settings.endpoint, hint, false).changed();
        let model_changed = field(
            ui,
            "Upstream model ID",
            &mut self.settings.model,
            "vendor/model-name",
            false,
        )
        .changed();
        let key_changed = self.key_field(ui);
        let auth_changed = self.settings.protocol == ModelProtocol::Anthropic
            && ui
                .checkbox(
                    &mut self.settings.anthropic_bearer,
                    "Send key as a bearer token",
                )
                .changed();
        if endpoint_changed
            || model_changed
            || key_changed
            || auth_changed
            || previous_protocol != self.settings.protocol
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
        let has_reasoning = !self.openai_effort.is_empty()
            || !self.anthropic_effort.is_empty()
            || !self.thinking_budgets.is_empty();
        egui::CollapsingHeader::new("Reasoning (optional)")
            .id_salt((
                "custom-model-reasoning",
                self.editing.as_ref().map(|_| self.id.as_str()),
            ))
            .default_open(self.editing.is_some() && has_reasoning)
            .show(ui, |ui| self.reasoning_fields(ui));
    }

    pub fn show(&mut self, context: &Context, connected: bool) -> FormResult {
        let editing = self.editing.is_some();
        let modal = widgets::dialog(if editing {
            "edit-custom-model"
        } else {
            "add-custom-model"
        })
        .show(context, |ui| {
            ui.set_width(ui.ctx().content_rect().width().min(512.0) - 40.0);
            let dismiss = widgets::dialog_header(
                ui,
                Icon::Sliders,
                if editing {
                    "Edit custom model"
                } else {
                    "Add custom model"
                },
                "Close custom model",
                self.pending.is_none(),
            );

            if let Some(id) = &self.saved {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(if editing {
                        format!(
                            "{} was updated. Changes apply from the next turn.",
                            self.settings.name.trim()
                        )
                    } else {
                        format!(
                            "{} was saved. Select it in the agent picker.",
                            self.settings.name.trim()
                        )
                    })
                    .color(theme::text()),
                );
                ui.label(RichText::new(format!("Custom ID: {id}")).color(theme::text_muted()));
                ui.add_space(8.0);
                return FormResult {
                    close: widgets::button(ui, ButtonKind::Primary, None, "Done").clicked()
                        || dismiss,
                    submit: None,
                };
            }

            ui.add(
                egui::Label::new(
                    RichText::new(if editing {
                        "Runs through OpenCode on the Meridian host. A turn already running finishes on the current settings."
                    } else {
                        "Runs through OpenCode on the Meridian host."
                    })
                    .color(theme::text_muted()),
                )
                .wrap(),
            );
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height((context.content_rect().height() - 170.0).max(120.0))
                .show(ui, |ui| {
                    ui.add_enabled_ui(self.pending.is_none(), |ui| self.fields(ui));
                });
            if let Some(error) = &self.error {
                ui.add(egui::Label::new(RichText::new(error).color(theme::danger())).wrap());
            } else if !connected {
                ui.label(
                    RichText::new("Connect to Meridian before testing or saving.")
                        .color(theme::text_muted()),
                );
            }
            if let Some(result) = &self.test_result {
                let (message, color) = match result {
                    Ok(()) => (
                        "Connection works. The model answered the test request.",
                        theme::success(),
                    ),
                    Err(message) => (message.as_str(), theme::danger()),
                };
                ui.add(egui::Label::new(RichText::new(message).color(color)).wrap());
            }
            ui.add_space(4.0);
            let can_test = connected
                && self.pending.is_none()
                && !self.settings.endpoint.trim().is_empty()
                && !self.settings.model.trim().is_empty();
            let can_save = can_test
                && !self.settings.name.trim().is_empty()
                && !self.id.trim().is_empty()
                && self.changed();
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
                                } else if editing {
                                    "Save changes"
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
                Some(self.test_command())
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

fn hint(ui: &mut Ui, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::body(12.0))
                .color(theme::text_faint()),
        )
        .wrap(),
    );
    ui.add_space(3.0);
}

pub(super) fn label(ui: &mut Ui, text: &str) -> egui::Response {
    ui.label(
        RichText::new(text)
            .font(theme::medium(12.0))
            .color(theme::text()),
    )
}

fn field(ui: &mut Ui, title: &str, value: &mut String, hint: &str, secret: bool) -> egui::Response {
    let label = label(ui, title);
    let response = widgets::input_bar()
        .show(ui, |ui| {
            ui.add(Field(
                widgets::bar_text(&mut Editable(value), hint)
                    .id(label.id.with("value"))
                    .desired_width(f32::INFINITY)
                    .password(secret),
            ))
            .labelled_by(label.id)
        })
        .inner;
    ui.add_space(3.0);
    response
}
