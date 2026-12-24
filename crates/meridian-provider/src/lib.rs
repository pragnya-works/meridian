//! Provider driver contracts and deterministic local providers.

pub mod acp;
pub mod agents;
mod approvals;
pub mod catalog;
pub mod codex;
mod continuity;
mod inbox;
mod slots;
mod user_input;

use async_trait::async_trait;
use meridian_core::domain::{
    AssistantStreamTiming, Attachment, ContextUsage, Message, PermissionDecision,
    ProviderRequestKind, Run, RuntimeMode, Thread, TurnItemKind, TurnItemStatus,
};
use meridian_core::handoff::Conversation;
use meridian_core::ids::{MessageId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_core::user_input::{Answers, InputStatus};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{broadcast, mpsc, oneshot};

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("provider `{0}` is not registered")]
    NotRegistered(String),
    #[error("provider runtime error: {0}")]
    Runtime(String),
    #[error("{0}")]
    Workspace(String),
    /// Nobody can tell whether the agent got what it was sent.
    #[error("{0}")]
    Unconfirmed(String),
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
    /// What came before this turn. A driver whose session does not hold it
    /// must give it to the agent.
    pub conversation: Conversation,
    /// MCP servers that the host offers this thread's agent, on top of those
    /// the user configured, in ACP's form. A driver whose agent cannot take
    /// them ignores them.
    pub tool_servers: Vec<serde_json::Value>,
}

/// A one-shot prompt answered outside the thread's provider session: a
/// title, a commit message or a pull request description. It never joins the
/// session, so it cannot consume conversation context or alter the coding
/// agent's behavior. Drivers run it without tools that write or execute.
#[derive(Clone)]
pub struct IsolatedPrompt {
    pub thread: Thread,
    pub prompt: String,
    pub limit: OutputLimit,
}

/// How much of the reply the caller uses. The agent protocols have no
/// max-output field, so drivers stop the turn once the limit is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputLimit {
    /// One short line, such as a title.
    Line,
    /// Text up to this many bytes.
    Bytes(usize),
}

impl OutputLimit {
    pub(crate) fn reached(self, output: &str) -> bool {
        match self {
            Self::Line => output.len() >= LINE_OUTPUT_BYTES || output.contains('\n'),
            Self::Bytes(limit) => output.len() >= limit,
        }
    }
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

/// A one-line reply is cut near this byte count.
const LINE_OUTPUT_BYTES: usize = 256;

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
    /// The agent took this turn in the session it calls `session_id`, which
    /// a later turn can reopen.
    SessionBound {
        thread_id: ThreadId,
        run_id: RunId,
        session_id: String,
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
        /// The tool call that launched the sub-agent this belongs to. The
        /// provider reports that call first, in the same turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_item_id: Option<TurnItemId>,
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
        /// The tool call that launched the sub-agent this belongs to. The
        /// provider reports that call first, in the same turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_item_id: Option<TurnItemId>,
        kind: ProviderRequestKind,
        prompt: String,
        payload: Option<serde_json::Value>,
    },
    /// The agent no longer waits for an approval it asked for.
    PermissionWithdrawn {
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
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

impl ProviderEvent {
    /// Records an item under the tool call that launched its sub-agent.
    fn launched_by(mut self, parent: Option<TurnItemId>) -> Self {
        if let Self::TurnItemUpdate { parent_item_id, .. } = &mut self {
            *parent_item_id = parent;
        }
        self
    }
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
    /// Any sub-agent can be stopped while the turn goes on. An agent that can
    /// stop only some marks their launches, see
    /// [`meridian_core::domain::TurnItem::stoppable`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_sub_agents: bool,
    /// The user can write to one sub-agent while it works.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub message_sub_agents: bool,
    pub approvals: bool,
    pub plan_mode: bool,
    pub model_selection: bool,
    pub reasoning: bool,
    /// The provider accepts a per-turn reasoning effort option.
    #[serde(default)]
    pub reasoning_effort: bool,
    /// The provider can answer an isolated one-shot prompt.
    #[serde(default)]
    pub isolated_prompts: bool,
}

/// What a user writes to one sub-agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubAgentMessage<'a> {
    pub id: &'a TurnItemId,
    pub text: &'a str,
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

/// The `description` an agent sent with a model or level, or nothing.
pub(crate) fn description_of(value: &serde_json::Value) -> String {
    value["description"].as_str().unwrap_or_default().to_owned()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    pub id: String,
    pub name: String,
    /// One line about the model in the agent's own words, when it sends one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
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

    /// Asks the sub-agent that the tool call `launch` started, and those
    /// below it, to stop. Its items report when it has.
    async fn stop_sub_agent(
        &self,
        _thread_id: &ThreadId,
        _run_id: &RunId,
        _launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        Ok(SteerDelivery::Unavailable)
    }

    /// Gives the working sub-agent that `launch` started a message.
    async fn message_sub_agent(
        &self,
        _thread_id: &ThreadId,
        _run_id: &RunId,
        _launch: &TurnItemId,
        _message: SubAgentMessage<'_>,
    ) -> Result<SteerDelivery, ProviderError> {
        Ok(SteerDelivery::Unavailable)
    }

    /// Answers a prompt outside the thread's session. `None` means the
    /// driver has no isolated completion channel; callers then fall back
    /// rather than paying for a full coding turn.
    async fn answer_isolated_prompt(
        &self,
        _request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        Ok(None)
    }

    async fn close_thread(&self, _thread_id: ThreadId) -> Result<(), ProviderError> {
        Ok(())
    }

    /// Called when the driver is registered. A driver whose models or
    /// capabilities can change after it first reports them calls
    /// [`ProviderChanges::notify`] each time they do.
    fn watch_changes(&self, _changes: ProviderChanges) {}
}

/// Tells clients that a provider's descriptor or model catalog changed and
/// should be read again.
#[derive(Clone, Debug)]
pub struct ProviderChanges {
    instance_id: String,
    sender: broadcast::Sender<String>,
}

impl ProviderChanges {
    pub fn notify(&self) {
        // No subscriber means no client is connected to refresh.
        let _ = self.sender.send(self.instance_id.clone());
    }
}

#[derive(Clone)]
pub struct ProviderRegistry {
    drivers: Arc<std::sync::RwLock<BTreeMap<String, Arc<dyn ProviderDriver>>>>,
    /// Instance ids of providers whose catalog changed.
    changes: broadcast::Sender<String>,
    /// The driver that owns each in-flight turn. Removing an agent from
    /// `drivers` hides it from new work, and this map keeps the process that
    /// is already running reachable until that turn releases it.
    turns: Arc<std::sync::RwLock<HashMap<RunId, TurnBinding>>>,
}

struct TurnBinding {
    driver: Arc<dyn ProviderDriver>,
    holders: usize,
}

/// Keeps a [`ProviderRegistry::bind_turn`] entry alive until the turn returns.
#[must_use = "dropping the lease releases the driver before the turn finishes"]
pub struct TurnLease {
    registry: ProviderRegistry,
    run_id: RunId,
    release: bool,
}

impl Drop for TurnLease {
    fn drop(&mut self) {
        if self.release {
            self.registry.release_turn(&self.run_id);
        }
    }
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self {
            drivers: Arc::default(),
            changes: broadcast::channel(64).0,
            turns: Arc::default(),
        }
    }
}

impl ProviderRegistry {
    pub fn register(&mut self, driver: Arc<dyn ProviderDriver>) {
        driver.watch_changes(ProviderChanges {
            instance_id: driver.instance_id().to_owned(),
            sender: self.changes.clone(),
        });
        self.drivers
            .write()
            .expect("provider registry poisoned")
            .insert(driver.instance_id().to_owned(), driver);
    }

    /// Instance ids of registered providers whose catalog changed, as they change.
    pub fn subscribe_changes(&self) -> broadcast::Receiver<String> {
        self.changes.subscribe()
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

    /// Remembers `driver` as the process that owns `run_id`.
    ///
    /// A later [`Self::unregister`] or [`Self::register`] of a different
    /// driver does not drop this one. Interrupt, steer, and close look it up
    /// with [`Self::driver_for_turn`] until every lease for the run is gone.
    /// Binding the same driver again only adds a holder. Binding a different
    /// driver while one is live leaves the live one in place: the returned
    /// lease then releases nothing.
    pub fn bind_turn(&self, run_id: RunId, driver: Arc<dyn ProviderDriver>) -> TurnLease {
        let mut turns = self.turns.write().expect("provider registry poisoned");
        match turns.get_mut(&run_id) {
            Some(binding) if Arc::ptr_eq(&binding.driver, &driver) => {
                binding.holders = binding.holders.saturating_add(1);
                TurnLease {
                    registry: self.clone(),
                    run_id,
                    release: true,
                }
            }
            Some(_) => TurnLease {
                registry: self.clone(),
                run_id,
                release: false,
            },
            None => {
                turns.insert(run_id.clone(), TurnBinding { driver, holders: 1 });
                TurnLease {
                    registry: self.clone(),
                    run_id,
                    release: true,
                }
            }
        }
    }

    fn release_turn(&self, run_id: &RunId) {
        let mut turns = match self.turns.write() {
            Ok(turns) => turns,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(binding) = turns.get_mut(run_id) else {
            return;
        };
        binding.holders = binding.holders.saturating_sub(1);
        if binding.holders == 0 {
            turns.remove(run_id);
        }
    }

    /// The driver that runs `run_id` now, if any does.
    pub fn driver_running(&self, run_id: &RunId) -> Option<Arc<dyn ProviderDriver>> {
        let turns = self.turns.read().expect("provider registry poisoned");
        turns.get(run_id).map(|turn| Arc::clone(&turn.driver))
    }

    /// The driver that started `run_id`, or the one currently registered
    /// when that turn never took a lease.
    pub fn driver_for_turn(
        &self,
        run_id: &RunId,
        instance_id: &str,
    ) -> Result<Arc<dyn ProviderDriver>, ProviderError> {
        match self.driver_running(run_id) {
            Some(driver) => Ok(driver),
            None => self.get(instance_id),
        }
    }

    /// True when `driver` is the Arc currently registered for `instance_id`.
    pub fn is_current(&self, instance_id: &str, driver: &Arc<dyn ProviderDriver>) -> bool {
        self.drivers
            .read()
            .expect("provider registry poisoned")
            .get(instance_id)
            .is_some_and(|current| Arc::ptr_eq(current, driver))
    }

    /// Distinct drivers that still own a turn for `instance_id` after the
    /// registered one was removed or replaced.
    pub fn leased_drivers(&self, instance_id: &str) -> Vec<Arc<dyn ProviderDriver>> {
        let turns = self.turns.read().expect("provider registry poisoned");
        let mut drivers = Vec::new();
        for binding in turns.values() {
            if binding.driver.instance_id() == instance_id
                && !drivers
                    .iter()
                    .any(|driver| Arc::ptr_eq(driver, &binding.driver))
            {
                drivers.push(Arc::clone(&binding.driver));
            }
        }
        drivers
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

    /// A deterministic commit message or pull request naming the changed
    /// files listed in the drafting prompt.
    fn draft(prompt: &str) -> String {
        let files = prompt
            .split("Changed files:\n")
            .nth(1)
            .and_then(|rest| rest.split("\n\nDiff:").next())
            .map(|files| {
                files
                    .lines()
                    .filter_map(|line| line.split_whitespace().last())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let subject = match files.as_slice() {
            [] => "Replay change".to_owned(),
            [only] => format!("Update {only}"),
            [first, rest @ ..] => format!("Update {first} and {} more", rest.len()),
        };
        format!("{subject}\n\nReplay draft covering {} files.", files.len())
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
                isolated_prompts: true,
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

    async fn answer_isolated_prompt(
        &self,
        request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        if let OutputLimit::Bytes(_) = request.limit {
            return Ok(Some(Self::draft(&request.prompt)));
        }
        // Extract the first user request rather than echoing the instructions.
        // This keeps replay output deterministic while exercising the same
        // scheduling, sanitization, persistence, and event path as a model.
        let arc_title = request
            .prompt
            .split("User request arc:\n")
            .nth(1)
            .and_then(|rest| rest.split("\n\nRecent conversation:").next())
            .and_then(|arc| {
                arc.lines().rev().find_map(|line| {
                    let (number, text) = line.split_once('.')?;
                    number.trim().parse::<u32>().ok()?;
                    Some(text.trim())
                })
            });
        let first_title = request
            .prompt
            .split("First user request:\n")
            .nth(1)
            .and_then(|rest| rest.split("\n\nUser request arc:").next())
            .map(str::trim);
        let title = arc_title
            .or(first_title)
            .filter(|text| !text.is_empty())
            .map(|text| format!("Replay: {}", meridian_core::title::derive_title(text)))
            .unwrap_or_else(|| "Replay conversation".to_owned());
        Ok(Some(title))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn driver(id: &str) -> Arc<dyn ProviderDriver> {
        Arc::new(ReplayProvider::with_instance_id(id))
    }

    #[test]
    fn a_turn_keeps_its_driver_after_the_agent_is_removed() {
        let mut registry = ProviderRegistry::default();
        let goose = driver("goose");
        registry.register(Arc::clone(&goose));
        let run_id = RunId::new();
        let lease = registry.bind_turn(run_id.clone(), Arc::clone(&goose));
        assert!(registry.unregister("goose"));

        let found = registry.driver_for_turn(&run_id, "goose").unwrap();
        assert!(Arc::ptr_eq(&found, &goose));
        assert!(matches!(
            registry.get("goose"),
            Err(ProviderError::NotRegistered(_))
        ));
        assert_eq!(registry.leased_drivers("goose").len(), 1);

        drop(lease);
        assert!(matches!(
            registry.driver_for_turn(&run_id, "goose"),
            Err(ProviderError::NotRegistered(_))
        ));
        assert!(registry.leased_drivers("goose").is_empty());
    }

    #[test]
    fn releasing_one_holder_leaves_the_other_bound() {
        let registry = ProviderRegistry::default();
        let goose = driver("goose");
        let run_id = RunId::new();
        let first = registry.bind_turn(run_id.clone(), Arc::clone(&goose));
        let second = registry.bind_turn(run_id.clone(), Arc::clone(&goose));
        drop(first);
        assert!(Arc::ptr_eq(
            &registry.driver_for_turn(&run_id, "goose").unwrap(),
            &goose
        ));
        drop(second);
        assert!(registry.driver_for_turn(&run_id, "goose").is_err());
    }

    #[test]
    fn a_second_driver_cannot_steal_a_live_turn() {
        let mut registry = ProviderRegistry::default();
        let original = driver("goose");
        let replacement = driver("goose");
        registry.register(Arc::clone(&original));
        let run_id = RunId::new();
        let live = registry.bind_turn(run_id.clone(), Arc::clone(&original));
        registry.register(Arc::clone(&replacement));
        let ignored = registry.bind_turn(run_id.clone(), Arc::clone(&replacement));

        assert!(registry.is_current("goose", &replacement));
        assert!(!registry.is_current("goose", &original));
        assert!(Arc::ptr_eq(
            &registry.driver_for_turn(&run_id, "goose").unwrap(),
            &original
        ));
        drop(ignored);
        assert!(Arc::ptr_eq(
            &registry.driver_for_turn(&run_id, "goose").unwrap(),
            &original
        ));
        let leased = registry.leased_drivers("goose");
        assert_eq!(leased.len(), 1);
        assert!(Arc::ptr_eq(&leased[0], &original));
        drop(live);
        assert!(Arc::ptr_eq(
            &registry.driver_for_turn(&run_id, "goose").unwrap(),
            &replacement
        ));
        assert!(registry.leased_drivers("goose").is_empty());
    }
}
