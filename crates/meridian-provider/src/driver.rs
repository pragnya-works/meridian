use super::ProviderError;
use super::event::ProviderEvent;
use super::request::{IsolatedPrompt, ProviderAttachment, ProviderTurnRequest};
use async_trait::async_trait;
use meridian_core::domain::Message;
use meridian_core::ids::{RunId, ThreadId, TurnItemId};
use serde::{Deserialize, Serialize};
use std::fmt::Debug;
use tokio::sync::{broadcast, mpsc};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub interrupt: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steer: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_sub_agents: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub message_sub_agents: bool,
    pub approvals: bool,
    pub plan_mode: bool,
    pub model_selection: bool,
    pub reasoning: bool,
    #[serde(default)]
    pub reasoning_effort: bool,
    #[serde(default)]
    pub isolated_prompts: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubAgentMessage<'a> {
    pub id: &'a TurnItemId,
    pub text: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SteerDelivery {
    Accepted,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDescriptor {
    pub instance_id: String,
    pub display_name: String,
    pub driver: String,
    pub capabilities: ProviderCapabilities,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningEffortOption {
    pub id: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ReasoningEffortOption {
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }
}

pub(crate) fn description_of(value: &serde_json::Value) -> String {
    value["description"].as_str().unwrap_or_default().to_owned()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<ReasoningEffortOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reasoning_discovery_pending: bool,
}

#[async_trait]
pub trait ProviderDriver: Send + Sync {
    fn instance_id(&self) -> &str;

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: self.instance_id().to_owned(),
            display_name: self.instance_id().to_owned(),
            driver: "custom".to_owned(),
            capabilities: ProviderCapabilities::default(),
        }
    }

    async fn list_models(&self, _cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        Ok(vec![])
    }

    async fn models_for_selection(
        &self,
        cwd: &str,
        _model: &str,
    ) -> Result<Vec<ModelOption>, ProviderError> {
        self.list_models(cwd).await
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError>;

    async fn steer_turn(
        &self,
        _thread_id: &ThreadId,
        _run_id: &RunId,
        _message: &Message,
        _attachments: &[ProviderAttachment],
    ) -> Result<SteerDelivery, ProviderError> {
        Ok(SteerDelivery::Unavailable)
    }

    async fn interrupt_turn(
        &self,
        _thread_id: ThreadId,
        _run_id: RunId,
    ) -> Result<(), ProviderError> {
        Ok(())
    }

    async fn stop_sub_agent(
        &self,
        _thread_id: &ThreadId,
        _run_id: &RunId,
        _launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        Ok(SteerDelivery::Unavailable)
    }

    async fn message_sub_agent(
        &self,
        _thread_id: &ThreadId,
        _run_id: &RunId,
        _launch: &TurnItemId,
        _message: SubAgentMessage<'_>,
    ) -> Result<SteerDelivery, ProviderError> {
        Ok(SteerDelivery::Unavailable)
    }

    async fn answer_isolated_prompt(
        &self,
        _request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        Ok(None)
    }

    async fn close_thread(&self, _thread_id: ThreadId) -> Result<(), ProviderError> {
        Ok(())
    }

    fn watch_changes(&self, _changes: ProviderChanges) {}
}

#[derive(Clone, Debug)]
pub struct ProviderChanges {
    pub(super) instance_id: String,
    pub(super) sender: broadcast::Sender<String>,
}

impl ProviderChanges {
    pub fn notify(&self) {
        let _ = self.sender.send(self.instance_id.clone());
    }
}
