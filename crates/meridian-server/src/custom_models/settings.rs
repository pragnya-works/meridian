use meridian_provider::catalog::PRESETS;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::net::IpAddr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelProtocol {
    #[default]
    OpenAi,
    Anthropic,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomModelSettings {
    pub name: String,
    pub model: String,
    pub endpoint: String,
    pub protocol: ModelProtocol,
    #[serde(default)]
    pub anthropic_bearer: bool,
    pub context_tokens: u32,
    pub output_tokens: u32,
    #[serde(default, skip_serializing_if = "CustomReasoning::is_empty")]
    pub reasoning: CustomReasoning,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomModelInput {
    pub id: String,
    #[serde(flatten)]
    pub settings: CustomModelSettings,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_key: String,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiKey {
    #[default]
    Saved,
    Keyless,
    Entered(String),
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct CustomModelEdit {
    pub id: String,
    #[serde(flatten)]
    pub settings: CustomModelSettings,
    pub api_key: ApiKey,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomReasoning {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effort: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedCustomModel {
    pub id: String,
    #[serde(flatten)]
    pub settings: CustomModelSettings,
    pub has_api_key: bool,
}

impl CustomReasoning {
    pub(super) fn is_empty(&self) -> bool {
        self.effort.is_empty() && self.budgets.is_empty()
    }

    pub(super) fn validate(
        &mut self,
        protocol: ModelProtocol,
        output_tokens: u32,
    ) -> Result<(), String> {
        if self.effort.len().saturating_add(self.budgets.len()) > 16 {
            return Err("Configure up to 16 reasoning choices.".into());
        }
        let mut ids = std::collections::HashSet::new();
        for effort in &mut self.effort {
            *effort = effort.trim().to_owned();
            if effort.is_empty()
                || effort.len() > 32
                || !effort.as_bytes()[0].is_ascii_lowercase()
                || !effort.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')
                })
                || effort == "default"
            {
                return Err("Enter reasoning levels as lowercase IDs using letters, digits, hyphens, or underscores. “default” is reserved.".into());
            }
            if !ids.insert(effort.clone()) {
                return Err("Reasoning choices must be unique.".into());
            }
        }
        if protocol == ModelProtocol::OpenAi && !self.budgets.is_empty() {
            return Err("Thinking budgets require the Anthropic Messages API.".into());
        }
        for budget in &self.budgets {
            if *budget < 1024 || *budget >= output_tokens {
                return Err(
                    "Each thinking budget must be at least 1,024 and less than max output tokens."
                        .into(),
                );
            }
            if !ids.insert(format!("budget-{budget}")) {
                return Err("Reasoning choices must be unique.".into());
            }
        }
        Ok(())
    }

    pub(super) fn variants(&self, protocol: ModelProtocol) -> Vec<Value> {
        self.effort
            .iter()
            .map(|effort| {
                let body = match protocol {
                    ModelProtocol::OpenAi => json!({"reasoning_effort": effort}),
                    ModelProtocol::Anthropic => json!({
                        "thinking": {"type": "adaptive"},
                        "output_config": {"effort": effort}
                    }),
                };
                json!({"id": effort, "body": body})
            })
            .chain(self.budgets.iter().map(|budget| {
                json!({
                    "id": format!("budget-{budget}"),
                    "name": format!("{budget} thinking tokens"),
                    "body": {"thinking": {"type": "enabled", "budget_tokens": budget}},
                })
            }))
            .collect()
    }
}

impl std::fmt::Debug for CustomModelInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CustomModelInput(..)")
    }
}

impl std::fmt::Debug for CustomModelEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CustomModelEdit(..)")
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Saved => "ApiKey::Saved",
            Self::Keyless => "ApiKey::Keyless",
            Self::Entered(_) => "ApiKey::Entered(..)",
        })
    }
}

impl ApiKey {
    pub fn is_entered(&self) -> bool {
        matches!(self, Self::Entered(key) if !key.is_empty())
    }
}

pub(super) const NOT_SAVED: &str = "This custom model is not saved on the host.";

impl CustomModelEdit {
    pub(super) fn resolve(
        self,
        saved: Option<&CustomModelInput>,
    ) -> Result<CustomModelInput, String> {
        let api_key = match self.api_key {
            ApiKey::Saved => saved
                .filter(|saved| saved.id == self.id)
                .ok_or(NOT_SAVED)?
                .api_key
                .clone(),
            ApiKey::Keyless => String::new(),
            ApiKey::Entered(key) => key,
        };
        Ok(CustomModelInput {
            id: self.id,
            settings: self.settings,
            api_key,
        })
    }
}

impl CustomModelSettings {
    fn validate_limits(&mut self) -> Result<(), String> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() || self.name.len() > 128 || self.name.chars().any(char::is_control)
        {
            return Err("Enter a display name of up to 128 bytes.".into());
        }
        if self.output_tokens == 0
            || self.context_tokens <= self.output_tokens
            || self.context_tokens > 10_000_000
        {
            return Err(
                "Context must exceed maximum output tokens and be at most 10,000,000.".into(),
            );
        }
        self.reasoning.validate(self.protocol, self.output_tokens)
    }
}

impl CustomModelInput {
    pub(super) fn validate(&mut self) -> Result<Url, String> {
        self.id = self.id.trim().to_owned();
        if self.id.is_empty()
            || self.id.len() > 64
            || !self.id.as_bytes()[0].is_ascii_lowercase()
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err("Custom ID must start with a lowercase letter and use only lowercase letters, digits, or hyphens (up to 64 characters).".into());
        }
        if self.id == "replay" || PRESETS.iter().any(|preset| preset.id == self.id) {
            return Err("This custom ID is reserved for a built-in agent.".into());
        }
        self.settings.validate_limits()?;
        self.validate_endpoint()
    }

    pub(super) fn validate_endpoint(&mut self) -> Result<Url, String> {
        let settings = &mut self.settings;
        settings.model = settings.model.trim().to_owned();
        if settings.model.is_empty()
            || settings.model.len() > 256
            || settings.model.chars().any(char::is_whitespace)
            || settings.model.chars().any(char::is_control)
        {
            return Err("Enter the model ID from your endpoint, without spaces.".into());
        }
        if self.api_key.len() > 8192
            || self
                .api_key
                .bytes()
                .any(|byte| !(0x21..=0x7e).contains(&byte))
        {
            return Err("The API key contains unsupported characters or is too long.".into());
        }
        #[cfg(not(unix))]
        if !self.api_key.is_empty() {
            return Err(
                "Saving API keys is not supported on this host. Use a keyless endpoint.".into(),
            );
        }
        let base = settings.endpoint.trim().trim_end_matches('/');
        let mut url = Url::parse(base).map_err(|_| "Enter a valid endpoint URL.")?;
        if url.scheme() == "http" && url.host_str() == Some("localhost") {
            url.set_host(Some("127.0.0.1"))
                .map_err(|_| "Invalid loopback URL.")?;
        }
        let loopback = url.host_str().is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|addr| addr.is_loopback())
        });
        if url.host().is_none()
            || !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || base.len() > 2048
        {
            return Err("Use HTTPS or a loopback HTTP address. Do not include credentials, query parameters, or fragments in the URL.".into());
        }
        let suffix = match settings.protocol {
            ModelProtocol::OpenAi => "/chat/completions",
            ModelProtocol::Anthropic => "/messages",
        };
        let path = url.path().trim_end_matches('/');
        let path = path.strip_suffix(suffix).unwrap_or(path);
        let root = if path.is_empty() { "/v1" } else { path };
        url.set_path(&format!("{root}/"));
        settings.endpoint = url.as_str().to_owned();
        Ok(url)
    }
}
