mod form_view;
mod list;

use crate::client::ClientCommand;
pub(crate) use list::{ListAction, SavedModels, show_list};
use meridian_server::custom_models::{
    ApiKey, CustomModelEdit, CustomModelInput, CustomModelSettings, CustomReasoning, ModelProtocol,
    SavedCustomModel,
};

pub(crate) struct CustomModelForm {
    editing: Option<Editing>,
    id: String,
    settings: CustomModelSettings,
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

    fn api_key(&self) -> ApiKey {
        match &self.editing {
            Some(editing) if editing.remove_key => ApiKey::Keyless,
            _ if !self.api_key.is_empty() => ApiKey::Entered(self.api_key.clone()),
            Some(_) => ApiKey::Saved,
            None => ApiKey::Keyless,
        }
    }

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
}
