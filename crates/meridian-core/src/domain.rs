use crate::ids::{
    CheckpointId, CommandId, MessageId, NodeId, ProjectId, ProviderSessionId, ProviderThreadId,
    ProviderTurnId, RunId, RuntimeRequestId, ThreadId, TurnItemId,
};
use crate::revert::{FileRevert, RepositorySnapshot};
use crate::user_input::{InputStatus, QuestionForm};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeMode {
    ApprovalRequired,
    AutoAcceptEdits,
    Auto,
    #[default]
    FullAccess,
}

impl RuntimeMode {
    pub fn rank(&self) -> u8 {
        match self {
            Self::ApprovalRequired => 0,
            Self::AutoAcceptEdits => 1,
            Self::Auto => 2,
            Self::FullAccess => 3,
        }
    }

    pub fn exceeds(&self, ceiling: Option<&Self>) -> bool {
        ceiling.is_some_and(|ceiling| self.rank() > ceiling.rank())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InteractionMode {
    #[default]
    Default,
    Plan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelection {
    pub provider_instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub title: String,
    pub workspace_root: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThreadTitleOrigin {
    /// Placeholder or generated text that Meridian may replace.
    Automatic,
    /// A name supplied after creation through the rename flow.
    Manual,
    /// Saved before provenance existed. Legacy rows become eligible only
    /// while their title still exactly matches the deterministic placeholder.
    #[default]
    Legacy,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadTitleState {
    #[serde(default)]
    pub origin: ThreadTitleOrigin,
    /// Latest conversation revision for which generation was scheduled.
    #[serde(default)]
    pub scheduled_revision: u32,
    /// Latest conversation revision whose generated title was accepted.
    #[serde(default)]
    pub generated_revision: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    #[serde(default)]
    pub title_state: ThreadTitleState,
    pub model_selection: ModelSelection,
    pub runtime_mode: RuntimeMode,
    pub interaction_mode: InteractionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub worktree_isolation: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queue_paused: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<DateTime<Utc>>,
    /// The provider's latest report of how full the conversation's context
    /// window is. Cleared when the thread moves to another provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextUsage>,
    /// The provider that ran the latest turn. `model_selection` is what the
    /// next turn will use; this moves only once a provider takes a turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_provider_instance_id: Option<String>,
    /// The agent's own session for this conversation, so a restarted agent or
    /// app can reattach to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session: Option<AgentSession>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSession {
    pub provider_instance_id: String,
    /// The id the agent gave the session.
    pub session_id: String,
    /// The directory the session works in.
    pub cwd: String,
    /// The latest run the agent is known to have taken in this session.
    pub run_id: RunId,
}

impl Thread {
    /// How long Meridian keeps an archived thread before deleting it.
    pub const ARCHIVE_RETENTION: chrono::TimeDelta = chrono::TimeDelta::days(30);

    /// The agent this conversation belongs to: whoever ran its latest turn,
    /// or the selected one while none has.
    pub fn agent_instance_id(&self) -> &str {
        self.last_provider_instance_id
            .as_deref()
            .unwrap_or(&self.model_selection.provider_instance_id)
    }

    /// When the retention sweep deletes this thread, if it is archived.
    pub fn deletes_at(&self) -> Option<DateTime<Utc>> {
        self.archived_at
            .map(|archived_at| archived_at + Self::ARCHIVE_RETENTION)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsage {
    /// Tokens the conversation occupies in the model's context window.
    pub used_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_tokens: Option<u64>,
}

impl ContextUsage {
    /// A zero window is how providers say they do not know it.
    pub fn new(used_tokens: u64, window_tokens: Option<u64>) -> Self {
        Self {
            used_tokens,
            window_tokens: window_tokens.filter(|window| *window > 0),
        }
    }

    /// Share of the window in use, capped at 1. Providers can briefly report
    /// more than the window, for example right before they compact.
    pub fn fraction(&self) -> Option<f64> {
        let window = self.window_tokens.filter(|window| *window > 0)?;
        Some((self.used_tokens as f64 / window as f64).min(1.0))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
    Developer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MessageStatus {
    Streaming,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub media_type: String,
    pub size: usize,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    pub role: MessageRole,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    pub status: MessageStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunStatus {
    Queued,
    Steering,
    Preparing,
    Starting,
    Running,
    Waiting,
    Interrupting,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl RunStatus {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::Steering
                | Self::Preparing
                | Self::Starting
                | Self::Running
                | Self::Waiting
                | Self::Interrupting
        )
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: RunId,
    pub thread_id: ThreadId,
    pub ordinal: u32,
    pub status: RunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_message_id: Option<MessageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_node_id: Option<NodeId>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TurnItemKind {
    UserMessage,
    AssistantMessage,
    Reasoning,
    ToolCall,
    CommandOutput,
    Plan,
    ProposedPlan,
    UserInputRequest,
    PermissionRequest,
    Error,
    Notification,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TurnItemStatus {
    Pending,
    Streaming,
    Completed,
    Failed,
    Cancelled,
}

impl TurnItemStatus {
    /// Whether the item is not over. Agents differ in what they call a step
    /// that is under way, so both count.
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Pending | Self::Streaming)
    }
}

/// A snapshot of the visible text received from the provider. Byte offsets
/// identify the first chunk and the end of the measured prefix of the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantStreamTiming {
    pub first_chunk_bytes: usize,
    pub streamed_bytes: usize,
    /// Time between receipt of the first and latest nonempty text deltas.
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TurnItem {
    pub id: TurnItemId,
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    /// The tool call that launched the sub-agent this item belongs to. Items
    /// of the thread's own agent have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_item_id: Option<TurnItemId>,
    pub ordinal: u32,
    pub kind: TurnItemKind,
    pub status: TurnItemStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

const STOP_REQUESTED: &str = "stopRequested";
const STOPPABLE: &str = "stoppable";
const MESSAGEABLE: &str = "messageable";

impl TurnItem {
    pub fn assistant_stream_timing(&self) -> Option<AssistantStreamTiming> {
        AssistantStreamTiming::deserialize(self.payload.as_ref()?.get("stream_timing")?).ok()
    }

    /// Whether this call launched a sub-agent.
    pub fn launches_agent(&self) -> bool {
        let payload = self.payload.as_ref();
        payload.is_some_and(|payload| payload["launchesAgent"] == true)
    }

    /// Whether the sub-agent that this call launched can be stopped. An agent
    /// that stops any of its sub-agents says so as a whole instead.
    pub fn stoppable(&self) -> bool {
        let payload = self.payload.as_ref();
        payload.is_some_and(|payload| payload[STOPPABLE] == true)
    }

    /// Whether the sub-agent that this call launched takes messages. An agent
    /// that takes them for any of its sub-agents says so as a whole instead.
    pub fn messageable(&self) -> bool {
        let payload = self.payload.as_ref();
        payload.is_some_and(|payload| payload[MESSAGEABLE] == true)
    }

    /// Whether the sub-agent that this call launched has yet to start, and
    /// takes messages to read when it does.
    pub fn is_queued(&self) -> bool {
        self.status == TurnItemStatus::Pending && self.launches_agent() && self.messageable()
    }

    /// Whether the user asked for the sub-agent that this call launched to
    /// stop, and it has not yet.
    pub fn stop_requested(&self) -> bool {
        let payload = self.payload.as_ref();
        payload.is_some_and(|payload| payload[STOP_REQUESTED] == true)
    }

    /// Ends what the user could ask of a sub-agent whose turn is over.
    pub(crate) fn release_sub_agent(&mut self) {
        if let Some(Value::Object(fields)) = &mut self.payload {
            fields.remove(STOP_REQUESTED);
            fields.remove(STOPPABLE);
            fields.remove(MESSAGEABLE);
        }
    }

    pub(crate) fn set_stop_requested(&mut self, requested: bool) {
        if requested {
            let payload = self
                .payload
                .get_or_insert_with(|| Value::Object(Default::default()));
            if let Some(fields) = payload.as_object_mut() {
                fields.insert(STOP_REQUESTED.to_owned(), Value::Bool(true));
            }
        } else if let Some(Value::Object(fields)) = &mut self.payload {
            fields.remove(STOP_REQUESTED);
        }
    }

    /// Whether this is a message the user sent to a sub-agent rather than to
    /// the agent of the thread.
    pub fn is_sub_agent_message(&self) -> bool {
        self.kind == TurnItemKind::UserMessage && self.parent_item_id.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderSessionStatus {
    Starting,
    Ready,
    Running,
    Waiting,
    Stopped,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckpointStatus {
    Completed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointFile {
    pub path: String,
    pub added_lines: u32,
    pub removed_lines: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub id: CheckpointId,
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub ordinal: u32,
    pub status: CheckpointStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_commit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<CheckpointFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Repositories outside the thread's folder that this snapshot covers as
    /// well, by absolute path. Their files are named the same way.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// Repositories besides the thread's folder that changed, inside it or
    /// elsewhere, with what is needed to take the change back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<RepositorySnapshot>,
    /// The folder the thread worked in, which can change between turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Set once the user took this turn's changes, and those since, back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revert: Option<FileRevert>,
    pub created_at: DateTime<Utc>,
}

/// What a snapshot found, before it is recorded as a [`Checkpoint`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CheckpointCapture {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_commit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<CheckpointFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Repositories outside the thread's folder that this snapshot covers as
    /// well, by absolute path. Their files are named the same way.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// Repositories besides the thread's folder that changed, inside it or
    /// elsewhere, with what is needed to take the change back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<RepositorySnapshot>,
    /// The folder the thread worked in, which can change between turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

impl Checkpoint {
    pub fn added_lines(&self) -> u32 {
        self.files.iter().map(|file| file.added_lines).sum()
    }

    pub fn removed_lines(&self) -> u32 {
        self.files.iter().map(|file| file.removed_lines).sum()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderSession {
    pub id: ProviderSessionId,
    pub provider_instance_id: String,
    pub status: ProviderSessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_phase: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderThread {
    pub id: ProviderThreadId,
    pub provider_session_id: ProviderSessionId,
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_thread_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderTurn {
    pub id: ProviderTurnId,
    pub provider_thread_id: ProviderThreadId,
    pub run_id: RunId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_turn_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderRequestKind {
    Command,
    FileRead,
    FileChange,
    McpElicitation,
    Permission,
    UserInput,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionDecision {
    Accept,
    AcceptForSession,
    AcceptAlways,
    Decline,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RuntimeRequest {
    pub id: RuntimeRequestId,
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    /// The tool call that launched the sub-agent asking, if one asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_item_id: Option<TurnItemId>,
    pub kind: ProviderRequestKind,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<PermissionDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_status: Option<InputStatus>,
}

impl RuntimeRequest {
    pub fn question_form(&self) -> Option<QuestionForm> {
        if self.kind != ProviderRequestKind::UserInput {
            return None;
        }
        QuestionForm::deserialize(self.payload.as_ref()?).ok()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<Thread>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<Run>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turn_items: Vec<TurnItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_requests: Vec<RuntimeRequest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkpoints: Vec<Checkpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub git_operations: Vec<crate::git::GitOperation>,
}

impl ThreadState {
    /// The oldest unfinished run owns the thread. Later queued runs wait for it.
    pub fn active_run(&self) -> Option<&Run> {
        self.runs.iter().find(|run| run.status.is_active())
    }

    pub fn next_run_ordinal(&self) -> u32 {
        self.runs.iter().map(|run| run.ordinal).max().unwrap_or(0) + 1
    }

    pub fn next_checkpoint_ordinal(&self) -> u32 {
        self.checkpoints
            .iter()
            .map(|checkpoint| checkpoint.ordinal)
            .max()
            .unwrap_or(0)
            + 1
    }

    pub fn next_item_ordinal(&self) -> u32 {
        self.turn_items
            .iter()
            .map(|item| item.ordinal)
            .max()
            .unwrap_or(0)
            + 1
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandReceipt {
    pub command_id: CommandId,
    pub command_type: String,
    pub status: CommandReceiptStatus,
    pub created_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CommandReceiptStatus {
    Accepted,
    Rejected,
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_modes_rank_by_capability() {
        assert!(!RuntimeMode::ApprovalRequired.exceeds(Some(&RuntimeMode::ApprovalRequired)));
        assert!(RuntimeMode::AutoAcceptEdits.exceeds(Some(&RuntimeMode::ApprovalRequired)));
        assert!(RuntimeMode::Auto.exceeds(Some(&RuntimeMode::AutoAcceptEdits)));
        assert!(RuntimeMode::FullAccess.exceeds(Some(&RuntimeMode::Auto)));
        assert!(!RuntimeMode::FullAccess.exceeds(Some(&RuntimeMode::FullAccess)));
        assert!(!RuntimeMode::FullAccess.exceeds(None));
    }

    #[test]
    fn context_fraction_normalizes_and_caps_usage() {
        assert_eq!(ContextUsage::new(25, Some(100)).fraction(), Some(0.25));
        assert_eq!(ContextUsage::new(150, Some(100)).fraction(), Some(1.0));
        assert_eq!(ContextUsage::new(25, Some(0)).fraction(), None);
        assert_eq!(ContextUsage::new(25, None).fraction(), None);
    }

    #[test]
    fn checkpoint_line_totals_sum_all_files() {
        let now = Utc::now();
        let file = |path: &str, added: u32, removed: u32| CheckpointFile {
            path: path.to_owned(),
            added_lines: added,
            removed_lines: removed,
        };
        let checkpoint = Checkpoint {
            id: CheckpointId::new(),
            thread_id: ThreadId::new(),
            run_id: RunId::new(),
            ordinal: 1,
            status: CheckpointStatus::Completed,
            commit_id: None,
            parent_commit_id: None,
            files: vec![file("a", 2, 1), file("b", 3, 4)],
            diff: None,
            error: None,
            created_at: now,
            folders: vec![],
            repositories: vec![],
            workspace: None,
            revert: None,
        };
        assert_eq!(checkpoint.added_lines(), 5);
        assert_eq!(checkpoint.removed_lines(), 5);
    }

    #[test]
    fn turn_items_decode_only_valid_assistant_stream_timing() {
        let timing = AssistantStreamTiming {
            first_chunk_bytes: 2,
            streamed_bytes: 10,
            elapsed_ms: 40,
        };
        let mut item = TurnItem {
            id: TurnItemId::new(),
            thread_id: ThreadId::new(),
            run_id: None,
            parent_item_id: None,
            ordinal: 1,
            kind: TurnItemKind::AssistantMessage,
            status: TurnItemStatus::Streaming,
            title: None,
            text: None,
            payload: Some(serde_json::json!({"stream_timing": timing})),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        assert_eq!(item.assistant_stream_timing(), Some(timing));
        item.payload = None;
        assert_eq!(item.assistant_stream_timing(), None);
        item.payload = Some(serde_json::json!({"stream_timing": {"bad": true}}));
        assert_eq!(item.assistant_stream_timing(), None);
    }

    #[test]
    fn runtime_requests_decode_question_forms_only_for_user_input() {
        let form = crate::user_input::QuestionForm {
            intro: None,
            questions: vec![crate::user_input::Question {
                id: "choice".to_owned(),
                header: None,
                prompt: "Choose".to_owned(),
                options: vec![crate::user_input::QuestionOption {
                    label: "One".to_owned(),
                    description: None,
                }],
                multiple: false,
                required: true,
                secret: false,
                text: crate::user_input::TextAnswer::Alongside,
            }],
        };
        let mut request = RuntimeRequest {
            id: RuntimeRequestId::new(),
            thread_id: ThreadId::new(),
            run_id: None,
            parent_item_id: None,
            kind: ProviderRequestKind::UserInput,
            prompt: "Choose".to_owned(),
            payload: Some(serde_json::to_value(&form).unwrap()),
            created_at: Utc::now(),
            resolved_at: None,
            decision: None,
            input_status: None,
        };
        assert_eq!(request.question_form(), Some(form));
        request.kind = ProviderRequestKind::Command;
        assert_eq!(request.question_form(), None);
        request.kind = ProviderRequestKind::UserInput;
        request.payload = Some(serde_json::json!({"questions": "bad"}));
        assert_eq!(request.question_form(), None);
        request.payload = None;
        assert_eq!(request.question_form(), None);
    }

    #[test]
    fn empty_thread_state_starts_ordinals_at_one() {
        let state = ThreadState::default();
        assert_eq!(state.next_run_ordinal(), 1);
        assert_eq!(state.next_checkpoint_ordinal(), 1);
        assert_eq!(state.next_item_ordinal(), 1);
    }

    #[test]
    fn directly_constructed_zero_context_windows_have_no_fraction() {
        let usage = ContextUsage {
            used_tokens: 25,
            window_tokens: Some(0),
        };
        assert_eq!(usage.fraction(), None);
    }

    #[test]
    fn ordinals_follow_the_highest_existing_run_checkpoint_and_item() {
        let now = Utc::now();
        let thread_id = ThreadId::new();
        let run_id = RunId::new();
        let state = ThreadState {
            runs: vec![Run {
                id: run_id.clone(),
                thread_id: thread_id.clone(),
                ordinal: 7,
                status: RunStatus::Completed,
                trigger_message_id: None,
                root_node_id: None,
                created_at: now,
                started_at: None,
                completed_at: None,
                error: None,
                metadata: Default::default(),
            }],
            checkpoints: vec![Checkpoint {
                id: CheckpointId::new(),
                thread_id: thread_id.clone(),
                run_id,
                ordinal: 4,
                status: CheckpointStatus::Completed,
                commit_id: None,
                parent_commit_id: None,
                files: vec![],
                diff: None,
                error: None,
                created_at: now,
                folders: vec![],
                repositories: vec![],
                workspace: None,
                revert: None,
            }],
            turn_items: vec![TurnItem {
                id: TurnItemId::new(),
                thread_id,
                run_id: None,
                parent_item_id: None,
                ordinal: 9,
                kind: TurnItemKind::AssistantMessage,
                status: TurnItemStatus::Completed,
                title: None,
                text: None,
                payload: None,
                created_at: now,
                updated_at: now,
            }],
            ..Default::default()
        };
        assert_eq!(state.next_run_ordinal(), 8);
        assert_eq!(state.next_checkpoint_ordinal(), 5);
        assert_eq!(state.next_item_ordinal(), 10);
    }
}
