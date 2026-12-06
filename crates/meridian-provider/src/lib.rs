//! Provider driver contracts and deterministic local providers.

pub mod acp;
pub mod agents;
pub mod catalog;
pub mod codex;
mod user_input;

use async_trait::async_trait;
use meridian_core::domain::{
    AssistantStreamTiming, Attachment, ContextUsage, Message, PermissionDecision,
    ProviderRequestKind, Run, RuntimeMode, Thread, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_core::user_input::{Answers, InputStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, oneshot};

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
    pub attachments: Vec<ProviderAttachment>,
    pub workspace_root: String,
    pub permission_handler: Arc<dyn PermissionHandler>,
}

#[derive(Clone, Debug)]
pub struct ProviderAttachment {
    pub metadata: Attachment,
    pub path: PathBuf,
}

impl ProviderAttachment {
    pub(crate) fn native_image(&self) -> bool {
        // Bound native payloads even when a message contains multiple images.
        self.metadata.size <= 4 * 1024 * 1024
            && matches!(
                self.metadata.media_type.as_str(),
                "image/png" | "image/jpeg"
            )
    }
}

pub(crate) fn prompt_text(text: &str, attachments: &[ProviderAttachment]) -> String {
    if attachments.is_empty() {
        return text.to_owned();
    }
    use std::fmt::Write as _;
    let mut prompt = text.to_owned();
    if !prompt.is_empty() {
        prompt.push_str("\n\n");
    }
    prompt.push_str("Attached files (read from these paths on the agent host as needed):\n");
    for file in attachments {
        let _ = writeln!(prompt, "- {:?}: {:?}", file.metadata.name, file.path);
    }
    prompt
}

/// Directory the agent works in for a turn: the thread's worktree when it
/// has one, otherwise the project root.
pub(crate) fn turn_cwd(request: &ProviderTurnRequest) -> String {
    request
        .thread
        .worktree_path
        .clone()
        .unwrap_or_else(|| request.workspace_root.clone())
}

/// Whether a runtime mode grants a request kind without asking the user.
pub(crate) fn auto_approves(mode: &RuntimeMode, kind: &ProviderRequestKind) -> bool {
    match mode {
        RuntimeMode::FullAccess | RuntimeMode::Auto => true,
        RuntimeMode::AutoAcceptEdits => matches!(
            kind,
            ProviderRequestKind::FileRead | ProviderRequestKind::FileChange
        ),
        RuntimeMode::ApprovalRequired => matches!(kind, ProviderRequestKind::FileRead),
    }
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

    fn register_user_input(&self, _id: &RuntimeRequestId) -> oneshot::Receiver<Option<Answers>> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(None);
        rx
    }

    fn abandon_user_input(&self, _id: &RuntimeRequestId) {}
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_timing: Option<AssistantStreamTiming>,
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
    UserInputClosed {
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        status: InputStatus,
    },
    /// The conversation's current context window use. Each report replaces
    /// the previous one.
    ContextUsage {
        thread_id: ThreadId,
        run_id: RunId,
        usage: ContextUsage,
    },
    TurnFinished {
        thread_id: ThreadId,
        run_id: RunId,
        status: TerminalRunStatus,
        error: Option<String>,
    },
}

#[derive(Default)]
struct AssistantStream {
    first: Option<(Instant, usize)>,
    bytes: usize,
}

impl AssistantStream {
    fn record(&mut self, received_at: Instant, chunk_bytes: usize) -> AssistantStreamTiming {
        let (first_at, first_chunk_bytes) = *self.first.get_or_insert((received_at, chunk_bytes));
        self.bytes += chunk_bytes;
        AssistantStreamTiming {
            first_chunk_bytes,
            streamed_bytes: self.bytes,
            elapsed_ms: received_at.duration_since(first_at).as_millis() as u64,
        }
    }
}

/// What a provider can do. Orchestration and clients branch on these, never
/// on provider names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub interrupt: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steer: bool,
    pub approvals: bool,
    pub plan_mode: bool,
    pub model_selection: bool,
    pub reasoning: bool,
    /// The provider accepts a per-turn reasoning effort option.
    #[serde(default)]
    pub reasoning_effort: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SteerDelivery {
    Accepted,
    /// The provider definitively did not accept the input.
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDescriptor {
    pub instance_id: String,
    pub display_name: String,
    /// Driver family, for display and diagnostics only.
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<ReasoningEffortOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    /// The provider must select this model before it can report its options.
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

    /// Models the provider offers for a workspace. Drivers may start the
    /// agent briefly to discover them; results are cached by the driver.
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

    async fn close_thread(&self, _thread_id: ThreadId) -> Result<(), ProviderError> {
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct ProviderRegistry {
    drivers: Arc<std::sync::RwLock<BTreeMap<String, Arc<dyn ProviderDriver>>>>,
}

impl ProviderRegistry {
    pub fn register(&mut self, driver: Arc<dyn ProviderDriver>) {
        self.drivers
            .write()
            .expect("provider registry poisoned")
            .insert(driver.instance_id().to_owned(), driver);
    }

    pub fn get(&self, instance_id: &str) -> Result<Arc<dyn ProviderDriver>, ProviderError> {
        self.drivers
            .read()
            .expect("provider registry poisoned")
            .get(instance_id)
            .cloned()
            .ok_or_else(|| ProviderError::NotRegistered(instance_id.to_owned()))
    }

    pub fn unregister(&mut self, instance_id: &str) -> bool {
        self.drivers
            .write()
            .expect("provider registry poisoned")
            .remove(instance_id)
            .is_some()
    }

    pub fn instance_ids(&self) -> Vec<String> {
        self.drivers
            .read()
            .expect("provider registry poisoned")
            .keys()
            .cloned()
            .collect()
    }

    pub fn descriptors(&self) -> Vec<ProviderDescriptor> {
        self.drivers
            .read()
            .expect("provider registry poisoned")
            .values()
            .map(|driver| driver.descriptor())
            .collect()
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

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: self.instance_id.clone(),
            display_name: "Replay (offline)".to_owned(),
            driver: "replay".to_owned(),
            capabilities: ProviderCapabilities {
                interrupt: true,
                ..ProviderCapabilities::default()
            },
        }
    }

    async fn list_models(&self, _cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        Ok(vec![ModelOption {
            id: "replay-small".to_owned(),
            name: "Replay small".to_owned(),
            ..ModelOption::default()
        }])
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
        let split = response.ceil_char_boundary(response.len().div_ceil(2));
        let mut stream = AssistantStream::default();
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
                    stream_timing: Some(stream.record(Instant::now(), chunk.len())),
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
