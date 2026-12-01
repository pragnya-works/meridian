//! Provider driver contracts and deterministic local providers.

pub mod acp;

use async_trait::async_trait;
use meridian_core::domain::{
    Message, PermissionDecision, ProviderRequestKind, Run, Thread, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("provider `{0}` is not registered")]
    NotRegistered(String),
    #[error("provider runtime error: {0}")]
    Runtime(String),
    #[error("provider event consumer stopped")]
    EventConsumerStopped,
}

#[derive(Clone)]
pub struct ProviderTurnRequest {
    pub thread: Thread,
    pub run: Run,
    pub prompt: Message,
    pub workspace_root: String,
    pub permission_handler: Arc<dyn PermissionHandler>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PermissionRequest {
    pub request_id: RuntimeRequestId,
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub kind: ProviderRequestKind,
    pub prompt: String,
    pub payload: Option<serde_json::Value>,
}

#[async_trait]
pub trait PermissionHandler: Send + Sync + Debug {
    async fn request_permission(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, ProviderError>;
}

/// Non-interactive fallback used in tests and unattended execution.
#[derive(Clone, Debug, Default)]
pub struct AutoPermissionHandler;

#[async_trait]
impl PermissionHandler for AutoPermissionHandler {
    async fn request_permission(
        &self,
        _request: PermissionRequest,
    ) -> Result<PermissionDecision, ProviderError> {
        Ok(PermissionDecision::Accept)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProviderEvent {
    TurnStarted {
        thread_id: ThreadId,
        run_id: RunId,
    },
    AssistantDelta {
        thread_id: ThreadId,
        run_id: RunId,
        message_id: MessageId,
        text: String,
    },
    TurnItemUpdate {
        thread_id: ThreadId,
        run_id: RunId,
        item_id: TurnItemId,
        kind: TurnItemKind,
        status: TurnItemStatus,
        title: Option<String>,
        text: Option<String>,
        payload: Option<serde_json::Value>,
        /// Append `text` to the item instead of replacing it.
        #[serde(default)]
        append_text: bool,
    },
    PermissionRequested {
        thread_id: ThreadId,
        run_id: RunId,
        request_id: RuntimeRequestId,
        kind: ProviderRequestKind,
        prompt: String,
        payload: Option<serde_json::Value>,
    },
    TurnFinished {
        thread_id: ThreadId,
        run_id: RunId,
        status: TerminalRunStatus,
        error: Option<String>,
    },
}

#[async_trait]
pub trait ProviderDriver: Send + Sync {
    fn instance_id(&self) -> &str;

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError>;

    async fn interrupt_turn(
        &self,
        _thread_id: ThreadId,
        _run_id: RunId,
    ) -> Result<(), ProviderError> {
        Ok(())
    }

    async fn close_thread(&self, _thread_id: ThreadId) -> Result<(), ProviderError> {
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct ProviderRegistry {
    drivers: BTreeMap<String, Arc<dyn ProviderDriver>>,
}

impl ProviderRegistry {
    pub fn register(&mut self, driver: Arc<dyn ProviderDriver>) {
        self.drivers.insert(driver.instance_id().to_owned(), driver);
    }

    pub fn get(&self, instance_id: &str) -> Result<Arc<dyn ProviderDriver>, ProviderError> {
        self.drivers
            .get(instance_id)
            .cloned()
            .ok_or_else(|| ProviderError::NotRegistered(instance_id.to_owned()))
    }

    pub fn instance_ids(&self) -> Vec<&str> {
        self.drivers.keys().map(String::as_str).collect()
    }
}

/// Deterministic provider used by tests and local development. It performs no
/// model or process I/O and produces the same response shape for every prompt.
pub struct ReplayProvider {
    instance_id: String,
}

impl Default for ReplayProvider {
    fn default() -> Self {
        Self {
            instance_id: "replay".to_owned(),
        }
    }
}

impl ReplayProvider {
    pub fn with_instance_id(instance_id: impl Into<String>) -> Self {
        Self {
            instance_id: instance_id.into(),
        }
    }

    fn response_text(prompt: &str) -> String {
        format!("Replay response to: {prompt}")
    }
}

#[async_trait]
impl ProviderDriver for ReplayProvider {
    fn instance_id(&self) -> &str {
        &self.instance_id
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let thread_id = request.thread.id;
        let run_id = request.run.id;
        events
            .send(ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;

        let message_id = MessageId::new();
        let response = Self::response_text(&request.prompt.text);
        let split = response.len().div_ceil(2);
        for chunk in [&response[..split], &response[split..]] {
            if chunk.is_empty() {
                continue;
            }
            events
                .send(ProviderEvent::AssistantDelta {
                    thread_id: thread_id.clone(),
                    run_id: run_id.clone(),
                    message_id: message_id.clone(),
                    text: chunk.to_owned(),
                })
                .await
                .map_err(|_| ProviderError::EventConsumerStopped)?;
        }

        events
            .send(ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        Ok(())
    }
}
