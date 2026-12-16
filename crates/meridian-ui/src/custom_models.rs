use crate::client::ClientCommand;
use crate::emoji::cluster::{Editable, Field};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, Color32, Context, CornerRadius, Frame, Layout, Margin, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use meridian_server::custom_models::{
    ApiKey, CustomModelEdit, CustomModelInput, CustomModelSettings, CustomReasoning, ModelProtocol,
    SavedCustomModel,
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
    let modal = widgets::dialog("custom-model-list").show(context, |ui| {
        ui.set_width(ui.ctx().content_rect().width().min(480.0) - 40.0);
        if widgets::dialog_header(
            ui,
            Icon::Sliders,
            "Custom models",
            "Close custom model",
            true,
        ) {
            return Some(ListAction::Close);
        }
        ui.add(
            egui::Label::new(
                RichText::new("Your own endpoints, run through OpenCode on the Meridian host.")
                    .font(theme::body(13.0))
                    .color(theme::text_muted()),
            )
            .wrap(),
        );
        ui.add_space(16.0);
        let mut action = None;
        let loading = widgets::busy(
            ui,
            egui::Id::unique("custom-models-loading"),
            models.is_none(),
        );
        match models {
            None => {
                // The card is held from the first frame so the dialog keeps
                // its size when the message appears.
                card(Margin::symmetric(16, 20)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add_visible(
                        loading,
                        egui::Label::new(
                            RichText::new("Loading saved models…")
                                .font(theme::body(13.0))
                                .color(theme::text_muted()),
                        ),
                    );
                });
            }
            Some(Err(error)) => {
                ui.horizontal(|ui| {
                    widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, theme::danger());
                    ui.add(egui::Label::new(RichText::new(error).color(theme::danger())).wrap());
                });
            }
            Some(Ok(models)) if models.is_empty() => empty_state(ui),
            Some(Ok(models)) => {
                card(Margin::same(4)).show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, true])
                        .max_height((context.content_rect().height() - 240.0).max(MODEL_ROW))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                            for (index, model) in models.iter().enumerate() {
                                if index > 0 {
                                    divider(ui);
                                }
                                let clicked = ui
                                    .push_id(&model.id, |ui| {
                                        ui.add_enabled_ui(connected, |ui| model_row(ui, model))
                                            .inner
                                    })
                                    .inner
                                    .clicked();
                                if clicked {
                                    action = Some(ListAction::Edit(model.clone()));
                                }
                            }
                        });
                });
            }
        }
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            if !connected {
                let (dot, _) = ui.allocate_exact_size(vec2(6.0, BUTTON_ROW), Sense::hover());
                widgets::paint_status_dot(ui, dot.center(), theme::warning(), false);
                ui.label(
                    RichText::new("Connect to Meridian to add or edit models.")
                        .font(theme::body(12.5))
                        .color(theme::text_muted()),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
            });
        });
        action
    });
    let close = modal.should_close();
    modal.inner.or(close.then_some(ListAction::Close))
}

const MODEL_ROW: f32 = 56.0;
const BUTTON_ROW: f32 = 32.0;
const MONOGRAM: f32 = 32.0;

/// The inset well that holds the saved models, matching the settings cards.
fn card(margin: Margin) -> Frame {
    Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(margin)
}

fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range().shrink(12.0),
        rect.center().y,
        Stroke::new(1.0, theme::border()),
    );
}

fn reasoning_summary(reasoning: &CustomReasoning) -> String {
    let plural = |count: usize, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    match (reasoning.effort.len(), reasoning.budgets.len()) {
        (0, 0) => "Default reasoning".into(),
        (efforts, 0) => plural(efforts, "effort level", "effort levels"),
        (0, budgets) => plural(budgets, "thinking budget", "thinking budgets"),
        (efforts, budgets) => format!(
            "{} · {}",
            plural(efforts, "effort", "efforts"),
            plural(budgets, "budget", "budgets")
        ),
    }
}

/// One saved model: monogram, name, ID and reasoning, with the protocol and
/// an edit affordance on the right. The whole row opens the model editor.
fn model_row(ui: &mut Ui, model: &SavedCustomModel) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), MODEL_ROW), Sense::click());
    let label = format!("Edit {}", model.settings.name);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::accesskit::Role::Button, ui.is_enabled(), &label)
    });
    let enabled = ui.is_enabled();
    let hovered = enabled && ui.rect_contains_pointer(rect);
    let hover = widgets::ease(ui, response.id.with("hover"), hovered);
    let radius = CornerRadius::same(theme::RADIUS);
    ui.painter().rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let inner = rect.shrink2(vec2(12.0, 0.0));
    let tile = Rect::from_min_size(
        pos2(inner.left(), rect.center().y - MONOGRAM / 2.0),
        egui::Vec2::splat(MONOGRAM),
    );
    ui.painter().rect(
        tile,
        CornerRadius::same(theme::RADIUS),
        theme::raised(),
        Stroke::new(1.0, theme::border_strong()),
        StrokeKind::Inside,
    );
    let initial = model
        .settings
        .name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect());
    widgets::centered_text(ui, tile, &initial, theme::semibold(13.0), theme::text());

    let chevron = Rect::from_center_size(
        pos2(inner.right() - widgets::ICON_INLINE / 2.0, rect.center().y),
        egui::Vec2::splat(widgets::ICON_INLINE),
    );
    widgets::paint_icon(
        ui,
        chevron,
        Icon::ChevronRight,
        theme::text_faint().lerp_to_gamma(theme::text_strong(), hover),
    );
    let protocol = match model.settings.protocol {
        ModelProtocol::OpenAi => "OpenAI",
        ModelProtocol::Anthropic => "Anthropic",
    };
    let text_left = tile.right() + 12.0;
    let pill_right = chevron.left() - 10.0;
    let pill = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(Rect::from_x_y_ranges(
                    text_left..=pill_right,
                    rect.y_range(),
                ))
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                widgets::pill(
                    ui,
                    protocol,
                    theme::text_muted(),
                    theme::surface_hover().lerp_to_gamma(theme::raised(), hover),
                )
            },
        )
        .inner;
    let text_rect = Rect::from_x_y_ranges(text_left..=pill.rect.left() - 12.0, rect.y_range())
        .shrink2(vec2(0.0, (MODEL_ROW - 38.0) / 2.0));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.spacing_mut().interact_size.y = 0.0;
            widgets::truncated(
                ui,
                RichText::new(&model.settings.name)
                    .font(theme::medium(14.0))
                    .color(theme::text_strong()),
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                widgets::truncated(
                    ui,
                    RichText::new(&model.id)
                        .font(theme::mono(11.5))
                        .color(theme::text_muted()),
                );
                ui.label(
                    RichText::new("·")
                        .font(theme::body(12.0))
                        .color(theme::text_faint()),
                );
                widgets::truncated(
                    ui,
                    RichText::new(reasoning_summary(&model.settings.reasoning))
                        .font(theme::body(12.0))
                        .color(theme::text_faint()),
                );
            });
        },
    );
    response.on_hover_text(label)
}

fn empty_state(ui: &mut Ui) {
    card(Margin::symmetric(24, 28)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (tile, _) = ui.allocate_exact_size(egui::Vec2::splat(40.0), Sense::hover());
            ui.painter().rect(
                tile,
                CornerRadius::same(theme::RADIUS_MD),
                theme::raised(),
                Stroke::new(1.0, theme::border_strong()),
                StrokeKind::Inside,
            );
            widgets::paint_icon(
                ui,
                Rect::from_center_size(tile.center(), egui::Vec2::splat(widgets::ICON_TOOLBAR)),
                Icon::Robot,
                theme::text_muted(),
            );
            ui.add_space(14.0);
            ui.label(
                RichText::new("No custom models yet")
                    .font(theme::medium(14.0))
                    .color(theme::text_strong()),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("Add an endpoint and it shows up in the model picker.")
                    .font(theme::body(12.5))
                    .color(theme::text_muted()),
            );
        });
    });
}

pub(crate) struct CustomModelForm {
    /// Set while changing a saved model instead of adding one.
    editing: Option<Editing>,
    id: String,
    settings: CustomModelSettings,
    /// A key typed into the form. Saved keys are never sent back to clients.
    api_key: String,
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

struct Editing {
    /// The settings the form opened with, to tell whether anything changed.
    original: CustomModelSettings,
    has_api_key: bool,
    remove_key: bool,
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
            editing: None,
            id: String::new(),
            settings: CustomModelSettings::default(),
            api_key: String::new(),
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
        let settings = model.settings;
        let efforts = settings.reasoning.effort.join(", ");
        let mut form = Self {
            id: model.id,
            context_tokens: settings.context_tokens.to_string(),
            output_tokens: settings.output_tokens.to_string(),
            thinking_budgets: settings
                .reasoning
                .budgets
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            ..Self::default()
        };
        match settings.protocol {
            ModelProtocol::OpenAi => form.openai_effort = efforts,
            ModelProtocol::Anthropic => form.anthropic_effort = efforts,
        }
        form.settings = settings;
        // Compare against the form's own reading of the saved values, so
        // reopening a model and saving at once changes nothing.
        let original = form.draft().unwrap_or_else(|_| form.settings.clone());
        form.editing = Some(Editing {
            original,
            has_api_key: model.has_api_key,
            remove_key: false,
        });
        form
    }

    fn reasoning_input(&self) -> Result<CustomReasoning, &'static str> {
        fn entries(value: &str) -> impl Iterator<Item = &str> {
            value
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
        }
        let (efforts, budgets) = match self.settings.protocol {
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

    /// The settings as entered, with the text fields parsed.
    fn draft(&self) -> Result<CustomModelSettings, &'static str> {
        let tokens = |value: &str| {
            value
                .trim()
                .parse()
                .map_err(|_| "Enter whole numbers for both token limits.")
        };
        Ok(CustomModelSettings {
            name: self.settings.name.trim().to_owned(),
            model: self.settings.model.trim().to_owned(),
            endpoint: self.settings.endpoint.trim().to_owned(),
            protocol: self.settings.protocol,
            anthropic_bearer: self.settings.protocol == ModelProtocol::Anthropic
                && self.settings.anthropic_bearer,
            context_tokens: tokens(&self.context_tokens)?,
            output_tokens: tokens(&self.output_tokens)?,
            reasoning: self.reasoning_input()?,
        })
    }

    /// The key an edit or a test uses: one typed into the form, none, or
    /// the one saved on the host.
    fn api_key(&self) -> ApiKey {
        match &self.editing {
            Some(editing) if editing.remove_key => ApiKey::Keyless,
            _ if !self.api_key.is_empty() => ApiKey::Entered(self.api_key.clone()),
            Some(_) => ApiKey::Saved,
            None => ApiKey::Keyless,
        }
    }

    /// Whether saving would change anything. A form that cannot be read
    /// counts as changed, so saving reports what is wrong with it.
    fn changed(&self) -> bool {
        self.editing.as_ref().is_none_or(|editing| {
            self.api_key() != ApiKey::Saved || self.draft().as_ref() != Ok(&editing.original)
        })
    }

    fn save_command(&self) -> Result<ClientCommand, &'static str> {
        let settings = self.draft()?;
        if self.editing.is_some() {
            return Ok(ClientCommand::UpdateCustomModel(CustomModelEdit {
                id: self.id.clone(),
                settings,
                api_key: self.api_key(),
            }));
        }
        Ok(ClientCommand::AddCustomModel(CustomModelInput {
            id: self.id.trim().to_owned(),
            settings,
            api_key: self.api_key.clone(),
        }))
    }

    /// A connection test of the endpoint, model ID, and key as entered. The
    /// rest of the form need not be complete yet.
    fn test_command(&self) -> ClientCommand {
        ClientCommand::TestCustomModel(CustomModelEdit {
            id: self.id.clone(),
            settings: CustomModelSettings {
                endpoint: self.settings.endpoint.trim().to_owned(),
                model: self.settings.model.trim().to_owned(),
                ..self.settings.clone()
            },
            api_key: self.api_key(),
        })
    }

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

    /// The custom ID: typed when adding, shown read-only when editing.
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

    /// The API key. An edit keeps the saved key unless one is typed in or
    /// it is removed. Returns whether the key the form uses changed.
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
            // Per saved model when editing; the ID being typed while adding
            // must not reset the section.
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

fn label(ui: &mut Ui, text: &str) -> egui::Response {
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
