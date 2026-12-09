use crate::domain::{
    AssistantStreamTiming, Attachment, Checkpoint, CheckpointFile, CheckpointStatus, ContextUsage,
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, PermissionDecision,
    ProviderRequestKind, Run, RunStatus, RuntimeMode, RuntimeRequest, Thread, ThreadState,
    ThreadTitleOrigin, ThreadTitleState, TurnItem, TurnItemKind, TurnItemStatus,
};
use crate::git::{GitAction, GitOperation, GitOperationResult, GitOperationStatus};
use crate::ids::{
    CheckpointId, CommandId, EventId, GitOperationId, MessageId, ProjectId, RunId,
    RuntimeRequestId, ThreadId, TurnItemId,
};
use crate::title::{
    clean_generated_title, completed_user_turns, derived_initial_title, legacy_title_is_automatic,
    title_checkpoint_crossed, title_generation_due,
};
use crate::user_input::{Answers, InputStatus};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageInput {
    pub message_id: MessageId,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::domain::Attachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OrchestrationCommand {
    ThreadCreate {
        command_id: CommandId,
        thread_id: ThreadId,
        project_id: ProjectId,
        title: String,
        model_selection: ModelSelection,
        runtime_mode: RuntimeMode,
        interaction_mode: InteractionMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree_path: Option<String>,
        #[serde(default)]
        worktree_isolation: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initial_message: Option<MessageInput>,
    },
    /// Changes thread settings. Absent fields are left unchanged; settings
    /// apply from the next turn.
    ThreadUpdate {
        command_id: CommandId,
        thread_id: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_selection: Option<ModelSelection>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runtime_mode: Option<RuntimeMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interaction_mode: Option<InteractionMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree_isolation: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree_path: Option<String>,
    },
    /// Applies a title produced by the background title worker. This command
    /// is internal: user renames continue through `ThreadUpdate` so provenance
    /// cannot be spoofed by a client.
    ThreadTitleGenerated {
        command_id: CommandId,
        thread_id: ThreadId,
        revision: u32,
        title: String,
    },
    ThreadArchive {
        command_id: CommandId,
        thread_id: ThreadId,
        archived: bool,
    },
    /// Permanently removes an archived thread and everything recorded for it.
    /// With `archived_before`, a thread that is no longer archived, or was
    /// archived after that time, is kept. The retention sweep uses this so it
    /// never deletes a thread the user unarchived or archived again.
    ThreadDelete {
        command_id: CommandId,
        thread_id: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        archived_before: Option<DateTime<Utc>>,
    },
    MessageDispatch {
        command_id: CommandId,
        thread_id: ThreadId,
        message_id: MessageId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::domain::Attachment>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_schema: Option<Value>,
    },
    MessageSteer {
        command_id: CommandId,
        thread_id: ThreadId,
        message_id: MessageId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::domain::Attachment>,
        target_run_id: RunId,
    },
    RunInterrupt {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    RunCancelQueued {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
    },
    RunSteerQueued {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        target_run_id: RunId,
    },
    /// Replaces the text of a follow-up that is still waiting in the queue.
    /// Attachments stay as they were sent.
    RunEditQueued {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        text: String,
    },
    QueueResume {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    ProviderTurnPreparing {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
    },
    ProviderSteerStarted {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        target_run_id: RunId,
    },
    ProviderSteerSettled {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        target_run_id: RunId,
        outcome: SteerOutcome,
    },
    ProviderTurnStarted {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
    },
    ProviderAssistantMessage {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        message_id: MessageId,
        text: String,
        #[serde(default)]
        delta: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_timing: Option<AssistantStreamTiming>,
    },
    ProviderPermissionRequest {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        request_id: RuntimeRequestId,
        kind: ProviderRequestKind,
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
    },
    PermissionResolve {
        command_id: CommandId,
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        decision: PermissionDecision,
    },
    UserInputResolve {
        command_id: CommandId,
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        // Answer text only lives in the live delivery broker, never in storage.
        #[serde(skip)]
        answers: Option<Answers>,
    },
    ProviderUserInputClosed {
        command_id: CommandId,
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        status: InputStatus,
    },
    ProviderTurnItemUpdate {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        item_id: TurnItemId,
        kind: TurnItemKind,
        status: TurnItemStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
        /// Append `text` to the existing item text instead of replacing it.
        #[serde(default)]
        append_text: bool,
    },
    ProviderTurnFinished {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        status: TerminalRunStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// A provider's report of the thread's context window use. Reports from a
    /// provider the thread no longer uses are ignored.
    ProviderContextUsage {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        provider_instance_id: String,
        usage: ContextUsage,
    },
    CheckpointCaptured {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        capture: CheckpointCapture,
    },
    /// A user asks for a commit, push or pull request on the thread's
    /// checkout. `operation_id` is chosen by the client so a retried request
    /// cannot start the operation twice.
    GitOperationRequest {
        command_id: CommandId,
        thread_id: ThreadId,
        operation_id: GitOperationId,
        action: GitAction,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_default_branch: bool,
    },
    /// The git worker began the operation. `head` is HEAD at that moment.
    GitOperationStarted {
        command_id: CommandId,
        thread_id: ThreadId,
        operation_id: GitOperationId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        head: Option<String>,
    },
    GitOperationSettled {
        command_id: CommandId,
        thread_id: ThreadId,
        operation_id: GitOperationId,
        result: GitOperationResult,
    },
}

impl OrchestrationCommand {
    pub fn submitted_message(&self) -> Option<(&MessageId, &str, &[Attachment])> {
        match self {
            Self::MessageDispatch {
                message_id,
                text,
                attachments,
                ..
            }
            | Self::MessageSteer {
                message_id,
                text,
                attachments,
                ..
            } => Some((message_id, text, attachments)),
            Self::ThreadCreate {
                initial_message: Some(message),
                ..
            } => Some((&message.message_id, &message.text, &message.attachments)),
            _ => None,
        }
    }

    pub fn command_id(&self) -> &CommandId {
        match self {
            Self::ThreadCreate { command_id, .. }
            | Self::ThreadUpdate { command_id, .. }
            | Self::ThreadTitleGenerated { command_id, .. }
            | Self::ThreadArchive { command_id, .. }
            | Self::ThreadDelete { command_id, .. }
            | Self::MessageDispatch { command_id, .. }
            | Self::MessageSteer { command_id, .. }
            | Self::RunInterrupt { command_id, .. }
            | Self::RunCancelQueued { command_id, .. }
            | Self::RunSteerQueued { command_id, .. }
            | Self::RunEditQueued { command_id, .. }
            | Self::QueueResume { command_id, .. }
            | Self::ProviderTurnPreparing { command_id, .. }
            | Self::ProviderSteerStarted { command_id, .. }
            | Self::ProviderSteerSettled { command_id, .. }
            | Self::ProviderTurnStarted { command_id, .. }
            | Self::ProviderAssistantMessage { command_id, .. }
            | Self::ProviderPermissionRequest { command_id, .. }
            | Self::PermissionResolve { command_id, .. }
            | Self::UserInputResolve { command_id, .. }
            | Self::ProviderUserInputClosed { command_id, .. }
            | Self::ProviderTurnItemUpdate { command_id, .. }
            | Self::ProviderTurnFinished { command_id, .. }
            | Self::ProviderContextUsage { command_id, .. }
            | Self::CheckpointCaptured { command_id, .. }
            | Self::GitOperationRequest { command_id, .. }
            | Self::GitOperationStarted { command_id, .. }
            | Self::GitOperationSettled { command_id, .. } => command_id,
        }
    }

    pub fn thread_id(&self) -> &ThreadId {
        match self {
            Self::ThreadCreate { thread_id, .. }
            | Self::ThreadUpdate { thread_id, .. }
            | Self::ThreadTitleGenerated { thread_id, .. }
            | Self::ThreadArchive { thread_id, .. }
            | Self::ThreadDelete { thread_id, .. }
            | Self::MessageDispatch { thread_id, .. }
            | Self::MessageSteer { thread_id, .. }
            | Self::RunInterrupt { thread_id, .. }
            | Self::RunCancelQueued { thread_id, .. }
            | Self::RunSteerQueued { thread_id, .. }
            | Self::RunEditQueued { thread_id, .. }
            | Self::QueueResume { thread_id, .. }
            | Self::ProviderTurnPreparing { thread_id, .. }
            | Self::ProviderSteerStarted { thread_id, .. }
            | Self::ProviderSteerSettled { thread_id, .. }
            | Self::ProviderTurnStarted { thread_id, .. }
            | Self::ProviderAssistantMessage { thread_id, .. }
            | Self::ProviderPermissionRequest { thread_id, .. }
            | Self::PermissionResolve { thread_id, .. }
            | Self::UserInputResolve { thread_id, .. }
            | Self::ProviderUserInputClosed { thread_id, .. }
            | Self::ProviderTurnItemUpdate { thread_id, .. }
            | Self::ProviderTurnFinished { thread_id, .. }
            | Self::ProviderContextUsage { thread_id, .. }
            | Self::CheckpointCaptured { thread_id, .. }
            | Self::GitOperationRequest { thread_id, .. }
            | Self::GitOperationStarted { thread_id, .. }
            | Self::GitOperationSettled { thread_id, .. } => thread_id,
        }
    }

    pub fn command_type(&self) -> &'static str {
        match self {
            Self::ThreadCreate { .. } => "thread.create",
            Self::ThreadUpdate { .. } => "thread.update",
            Self::ThreadTitleGenerated { .. } => "thread.title-generated",
            Self::ThreadArchive { archived: true, .. } => "thread.archive",
            Self::ThreadArchive {
                archived: false, ..
            } => "thread.unarchive",
            Self::ThreadDelete { .. } => "thread.delete",
            Self::MessageDispatch { .. } => "message.dispatch",
            Self::MessageSteer { .. } => "message.steer",
            Self::RunInterrupt { .. } => "run.interrupt",
            Self::RunCancelQueued { .. } => "run.cancel-queued",
            Self::RunSteerQueued { .. } => "run.steer-queued",
            Self::RunEditQueued { .. } => "run.edit-queued",
            Self::QueueResume { .. } => "queue.resume",
            Self::ProviderTurnPreparing { .. } => "provider.turn-preparing",
            Self::ProviderSteerStarted { .. } => "provider.steer-started",
            Self::ProviderSteerSettled { .. } => "provider.steer-settled",
            Self::ProviderTurnStarted { .. } => "provider.turn-started",
            Self::ProviderAssistantMessage { .. } => "provider.assistant-message",
            Self::ProviderPermissionRequest { .. } => "provider.permission-request",
            Self::PermissionResolve { .. } => "permission.resolve",
            Self::UserInputResolve { .. } => "user-input.resolve",
            Self::ProviderUserInputClosed { .. } => "provider.user-input-closed",
            Self::ProviderTurnItemUpdate { .. } => "provider.turn-item-update",
            Self::ProviderTurnFinished { .. } => "provider.turn-finished",
            Self::ProviderContextUsage { .. } => "provider.context-usage",
            Self::CheckpointCaptured { .. } => "checkpoint.captured",
            Self::GitOperationRequest { .. } => "git.request",
            Self::GitOperationStarted { .. } => "git.started",
            Self::GitOperationSettled { .. } => "git.settled",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TerminalRunStatus {
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteerOutcome {
    Delivered,
    Queue,
    Failed(String),
}

impl From<TerminalRunStatus> for RunStatus {
    fn from(value: TerminalRunStatus) -> Self {
        match value {
            TerminalRunStatus::Completed => Self::Completed,
            TerminalRunStatus::Failed => Self::Failed,
            TerminalRunStatus::Cancelled => Self::Cancelled,
            TerminalRunStatus::Interrupted => Self::Interrupted,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DomainEventKind {
    ThreadCreated {
        thread: Thread,
    },
    ThreadUpdated {
        thread: Thread,
    },
    MessageUpdated {
        message: Message,
    },
    RunUpdated {
        run: Run,
    },
    TurnItemUpdated {
        item: TurnItem,
    },
    RuntimeRequestUpdated {
        request: RuntimeRequest,
    },
    CheckpointUpdated {
        checkpoint: Checkpoint,
    },
    GitOperationUpdated {
        operation: GitOperation,
    },
    /// The thread and everything recorded for it were removed. This is the
    /// only event the store keeps for a deleted thread.
    ThreadDeleted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DomainEvent {
    pub id: EventId,
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    pub occurred_at: DateTime<Utc>,
    #[serde(flatten)]
    pub kind: DomainEventKind,
}

impl DomainEvent {
    fn new(
        thread_id: ThreadId,
        run_id: Option<RunId>,
        occurred_at: DateTime<Utc>,
        kind: DomainEventKind,
    ) -> Self {
        Self {
            id: EventId::new(),
            thread_id,
            run_id,
            occurred_at,
            kind,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EffectIntent {
    OpenProviderSession {
        thread_id: ThreadId,
    },
    StartProviderTurn {
        thread_id: ThreadId,
        run_id: RunId,
        message_id: MessageId,
    },
    SteerProviderTurn {
        thread_id: ThreadId,
        run_id: RunId,
        target_run_id: RunId,
        message_id: MessageId,
    },
    InterruptProviderTurn {
        thread_id: ThreadId,
        run_id: RunId,
    },
    DeliverUserInput {
        thread_id: ThreadId,
        run_id: RunId,
        request_id: RuntimeRequestId,
    },
    CaptureCheckpoint {
        thread_id: ThreadId,
        run_id: RunId,
    },
    /// Generates a semantic title outside the conversation. `revision` is the
    /// user-turn revision whose transcript the worker must use; stale revisions
    /// are ignored before any provider call.
    GenerateThreadTitle {
        thread_id: ThreadId,
        revision: u32,
    },
    /// Releases a provider's session for a thread, for example after the
    /// thread moved to another provider or was archived.
    CloseProviderSession {
        thread_id: ThreadId,
        provider_instance_id: String,
    },
    /// Removes files a deleted thread left on the host: its managed worktree,
    /// checkpoint refs and cached attachment copies. Runs after every earlier
    /// effect for the thread has finished.
    DeleteThreadFiles {
        thread_id: ThreadId,
        project_id: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree_path: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachment_message_ids: Vec<MessageId>,
    },
    /// Executes a commit, push or pull request recorded on the thread.
    RunGitOperation {
        thread_id: ThreadId,
        operation_id: GitOperationId,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CommandDecision {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<DomainEvent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectIntent>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommandRejection {
    #[error("thread already exists")]
    ThreadAlreadyExists,
    #[error("thread does not exist")]
    ThreadMissing,
    #[error("thread is archived")]
    ThreadArchived,
    #[error("archive the thread before deleting it")]
    ThreadNotArchived,
    #[error("run does not exist")]
    RunMissing,
    #[error("run is already terminal")]
    RunAlreadyTerminal,
    #[error("run has already started")]
    RunNotQueued,
    #[error("another run is ahead of this run in the thread")]
    RunNotFirst,
    #[error("the requested turn is no longer accepting steering")]
    RunNotSteerable,
    #[error("this follow-up is being delivered to the provider")]
    SteerInFlight,
    #[error("message text is empty")]
    EmptyMessage,
    #[error("runtime request does not exist or is already resolved")]
    RuntimeRequestMissing,
    #[error("the answers do not match the questions")]
    InvalidUserInput,
    #[error("thread title is empty")]
    EmptyTitle,
    #[error("thread has an active run; interrupt it first")]
    ThreadBusy,
    #[error("another git operation is still running on this thread")]
    GitOperationInFlight,
    #[error("git operation does not exist")]
    GitOperationMissing,
    #[error("git operation already finished")]
    GitOperationFinished,
    #[error("commit message is empty")]
    EmptyCommitMessage,
    #[error("pull request title is empty")]
    EmptyPullRequestTitle,
    #[error("the agent is working; commit after the turn finishes")]
    AgentWorking,
}

impl ThreadState {
    /// Folds a committed event into this projection. Events carry full entity
    /// snapshots, so applying one twice, or applying an older snapshot before
    /// a newer one, converges on the newest state. Events for other threads
    /// are ignored.
    pub fn apply(&mut self, event: &DomainEvent) {
        if self
            .thread
            .as_ref()
            .is_some_and(|thread| thread.id != event.thread_id)
        {
            return;
        }
        match &event.kind {
            DomainEventKind::ThreadCreated { thread }
            | DomainEventKind::ThreadUpdated { thread } => {
                self.thread = Some(thread.clone());
            }
            DomainEventKind::MessageUpdated { message } => {
                upsert_by(&mut self.messages, message, |item| &item.id);
            }
            DomainEventKind::RunUpdated { run } => upsert_by(&mut self.runs, run, |item| &item.id),
            DomainEventKind::TurnItemUpdated { item } => {
                let moved = item.kind == TurnItemKind::UserMessage
                    && self
                        .turn_items
                        .iter()
                        .any(|old| old.id == item.id && old.ordinal != item.ordinal);
                upsert_by(&mut self.turn_items, item, |item| &item.id);
                if moved {
                    self.turn_items.sort_by_key(|item| item.ordinal);
                }
            }
            DomainEventKind::RuntimeRequestUpdated { request } => {
                upsert_by(&mut self.runtime_requests, request, |item| &item.id);
            }
            DomainEventKind::CheckpointUpdated { checkpoint } => {
                upsert_by(&mut self.checkpoints, checkpoint, |item| &item.id);
            }
            DomainEventKind::GitOperationUpdated { operation } => {
                upsert_by(&mut self.git_operations, operation, |item| &item.id);
            }
            DomainEventKind::ThreadDeleted => *self = Self::default(),
        }
    }
}

fn upsert_by<T: Clone, K: PartialEq>(items: &mut Vec<T>, item: &T, key: impl Fn(&T) -> &K) {
    match items.iter_mut().find(|existing| key(existing) == key(item)) {
        Some(existing) => *existing = item.clone(),
        None => items.push(item.clone()),
    }
}

pub struct Orchestrator;

impl Orchestrator {
    pub fn decide(
        state: &ThreadState,
        command: &OrchestrationCommand,
        now: DateTime<Utc>,
    ) -> Result<CommandDecision, CommandRejection> {
        match command {
            OrchestrationCommand::ThreadCreate {
                thread_id,
                project_id,
                title,
                model_selection,
                runtime_mode,
                interaction_mode,
                branch,
                worktree_path,
                worktree_isolation,
                initial_message,
                ..
            } => {
                if state.thread.is_some() {
                    return Err(CommandRejection::ThreadAlreadyExists);
                }

                let title_origin = initial_message
                    .as_ref()
                    .map(|input| {
                        let derived = derived_initial_title(
                            &input.text,
                            input.attachments.first().map(|file| file.name.as_str()),
                        );
                        if *title == derived {
                            ThreadTitleOrigin::Automatic
                        } else {
                            ThreadTitleOrigin::Manual
                        }
                    })
                    .unwrap_or(ThreadTitleOrigin::Manual);
                let thread = Thread {
                    id: thread_id.clone(),
                    project_id: project_id.clone(),
                    title: title.clone(),
                    title_state: ThreadTitleState {
                        origin: title_origin,
                        scheduled_revision: 0,
                        generated_revision: 0,
                    },
                    model_selection: model_selection.clone(),
                    runtime_mode: runtime_mode.clone(),
                    interaction_mode: interaction_mode.clone(),
                    branch: branch.clone(),
                    worktree_path: worktree_path.clone(),
                    worktree_isolation: *worktree_isolation || worktree_path.is_some(),
                    queue_paused: false,
                    created_at: now,
                    updated_at: now,
                    archived_at: None,
                    settled_at: None,
                    context_usage: None,
                };
                let mut decision = CommandDecision::default();
                decision.events.push(DomainEvent::new(
                    thread_id.clone(),
                    None,
                    now,
                    DomainEventKind::ThreadCreated { thread },
                ));

                if let Some(input) = initial_message {
                    if input.text.trim().is_empty() && input.attachments.is_empty() {
                        return Err(CommandRejection::EmptyMessage);
                    }
                    let (message, item, run) = queued_user_turn(
                        state,
                        thread_id.clone(),
                        input.message_id.clone(),
                        input.text.clone(),
                        input.attachments.clone(),
                        now,
                    );
                    push_user_turn(&mut decision, message, item, run, now);
                }
                Ok(decision)
            }
            OrchestrationCommand::ThreadUpdate {
                thread_id,
                title,
                model_selection,
                runtime_mode,
                interaction_mode,
                worktree_isolation,
                branch,
                worktree_path,
                ..
            } => {
                let current = existing_thread(state, thread_id)?;
                let mut thread = current.clone();
                if let Some(title) = title {
                    let title = title.trim();
                    if title.is_empty() {
                        return Err(CommandRejection::EmptyTitle);
                    }
                    let changed = title != current.title;
                    title.clone_into(&mut thread.title);
                    if changed {
                        thread.title_state.origin = ThreadTitleOrigin::Manual;
                    }
                }
                let mut effects = vec![];
                if let Some(selection) = model_selection {
                    if selection.provider_instance_id
                        != current.model_selection.provider_instance_id
                    {
                        if state.runs.iter().any(|run| {
                            run.status.is_active()
                                && (!current.queue_paused || run.status != RunStatus::Queued)
                        }) {
                            return Err(CommandRejection::ThreadBusy);
                        }
                        effects.push(EffectIntent::CloseProviderSession {
                            thread_id: thread_id.clone(),
                            provider_instance_id: current
                                .model_selection
                                .provider_instance_id
                                .clone(),
                        });
                        // The next provider starts its own session.
                        thread.context_usage = None;
                    }
                    thread.model_selection = selection.clone();
                }
                if let Some(mode) = runtime_mode {
                    thread.runtime_mode = mode.clone();
                }
                if let Some(mode) = interaction_mode {
                    thread.interaction_mode = mode.clone();
                }
                if let Some(branch) = branch {
                    thread.branch = Some(branch.clone());
                }
                if let Some(path) = worktree_path {
                    thread.worktree_path = Some(path.clone());
                }
                // Once prepared, later turns stay with the thread's files.
                thread.worktree_isolation = thread.worktree_path.is_some()
                    || worktree_isolation.unwrap_or(current.worktree_isolation);
                if thread == *current {
                    return Ok(CommandDecision::default());
                }
                thread.updated_at = now;
                Ok(CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        None,
                        now,
                        DomainEventKind::ThreadUpdated { thread },
                    )],
                    effects,
                })
            }
            OrchestrationCommand::ThreadTitleGenerated {
                thread_id,
                revision,
                title,
                ..
            } => {
                let current = existing_thread(state, thread_id)?;
                if !title_generation_due(state, *revision) {
                    return Ok(CommandDecision::default());
                }
                let Some(title) = clean_generated_title(title) else {
                    return Ok(CommandDecision::default());
                };
                let mut thread = current.clone();
                thread.title = title;
                thread.title_state.origin = ThreadTitleOrigin::Automatic;
                thread.title_state.generated_revision =
                    thread.title_state.generated_revision.max(*revision);
                if thread == *current {
                    return Ok(CommandDecision::default());
                }
                // A title-only write is not conversation activity. Keeping
                // `updated_at` stable avoids reordering the sidebar.
                thread.updated_at = current.updated_at;
                Ok(CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        None,
                        now,
                        DomainEventKind::ThreadUpdated { thread },
                    )],
                    effects: vec![],
                })
            }
            OrchestrationCommand::ThreadArchive {
                thread_id,
                archived,
                ..
            } => {
                let current = existing_thread(state, thread_id)?;
                if current.archived_at.is_some() == *archived {
                    return Ok(CommandDecision::default());
                }
                let mut thread = current.clone();
                let mut effects = vec![];
                if *archived {
                    if state.active_run().is_some() {
                        return Err(CommandRejection::ThreadBusy);
                    }
                    thread.archived_at = Some(now);
                    effects.push(EffectIntent::CloseProviderSession {
                        thread_id: thread_id.clone(),
                        provider_instance_id: thread.model_selection.provider_instance_id.clone(),
                    });
                } else {
                    thread.archived_at = None;
                }
                thread.updated_at = now;
                Ok(CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        None,
                        now,
                        DomainEventKind::ThreadUpdated { thread },
                    )],
                    effects,
                })
            }
            OrchestrationCommand::ThreadDelete {
                thread_id,
                archived_before,
                ..
            } => {
                let thread = existing_thread(state, thread_id)?;
                match (thread.archived_at, archived_before) {
                    (None, None) => return Err(CommandRejection::ThreadNotArchived),
                    (None, Some(_)) => return Ok(CommandDecision::default()),
                    (Some(archived_at), Some(cutoff)) if archived_at > *cutoff => {
                        return Ok(CommandDecision::default());
                    }
                    (Some(_), _) => {}
                }
                if state.active_run().is_some() {
                    return Err(CommandRejection::ThreadBusy);
                }
                Ok(CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        None,
                        now,
                        DomainEventKind::ThreadDeleted,
                    )],
                    effects: vec![EffectIntent::DeleteThreadFiles {
                        thread_id: thread_id.clone(),
                        project_id: thread.project_id.clone(),
                        worktree_path: thread.worktree_path.clone(),
                        attachment_message_ids: state
                            .messages
                            .iter()
                            .filter(|message| !message.attachments.is_empty())
                            .map(|message| message.id.clone())
                            .collect(),
                    }],
                })
            }
            OrchestrationCommand::MessageDispatch {
                thread_id,
                message_id,
                text,
                attachments,
                ..
            }
            | OrchestrationCommand::MessageSteer {
                thread_id,
                message_id,
                text,
                attachments,
                ..
            } => {
                let thread = state
                    .thread
                    .as_ref()
                    .ok_or(CommandRejection::ThreadMissing)?;
                if thread.id != *thread_id {
                    return Err(CommandRejection::ThreadMissing);
                }
                if thread.archived_at.is_some() {
                    return Err(CommandRejection::ThreadArchived);
                }
                if text.trim().is_empty() && attachments.is_empty() {
                    return Err(CommandRejection::EmptyMessage);
                }

                let (message, item, run) = queued_user_turn(
                    state,
                    thread_id.clone(),
                    message_id.clone(),
                    text.clone(),
                    attachments.clone(),
                    now,
                );
                let mut decision = CommandDecision::default();
                if let OrchestrationCommand::MessageSteer { target_run_id, .. } = command
                    && state.active_run().is_some_and(|active| {
                        active.id == *target_run_id && active.status == RunStatus::Running
                    })
                {
                    decision.effects.push(EffectIntent::SteerProviderTurn {
                        thread_id: thread_id.clone(),
                        run_id: run.id.clone(),
                        target_run_id: target_run_id.clone(),
                        message_id: message_id.clone(),
                    });
                }
                push_user_turn(&mut decision, message, item, run, now);
                Ok(decision)
            }
            OrchestrationCommand::RunInterrupt {
                thread_id,
                run_id,
                reason,
                ..
            } => {
                let run = find_run(state, thread_id, run_id)?;
                if run.status == RunStatus::Queued {
                    return Ok(cancel_queued_run(state, run, now));
                }
                if run.status == RunStatus::Steering {
                    return Err(CommandRejection::SteerInFlight);
                }
                if run.status == RunStatus::Interrupting {
                    return Ok(CommandDecision::default());
                }
                if run.status.is_terminal() {
                    return Err(CommandRejection::RunAlreadyTerminal);
                }

                let mut run = run.clone();
                run.status = RunStatus::Interrupting;
                if let Some(reason) = reason {
                    run.metadata
                        .insert("interrupt_reason".to_owned(), Value::String(reason.clone()));
                }
                let effects = run.started_at.is_some().then(|| interrupt_effect(&run));
                let mut decision = CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        Some(run_id.clone()),
                        now,
                        DomainEventKind::RunUpdated { run },
                    )],
                    effects: effects.into_iter().collect(),
                };
                cancel_open_requests(state, run_id, now, &mut decision);
                pause_pending_queue(state, run_id, now, &mut decision);
                Ok(decision)
            }
            OrchestrationCommand::RunCancelQueued {
                thread_id, run_id, ..
            } => {
                let run = find_run(state, thread_id, run_id)?;
                if run.status == RunStatus::Cancelled {
                    return Ok(CommandDecision::default());
                }
                if run.status != RunStatus::Queued {
                    return Err(CommandRejection::RunNotQueued);
                }
                Ok(cancel_queued_run(state, run, now))
            }
            OrchestrationCommand::QueueResume { thread_id, .. } => {
                existing_thread(state, thread_id)?;
                Ok(CommandDecision {
                    events: queue_state_event(state, false, now).into_iter().collect(),
                    effects: vec![],
                })
            }
            OrchestrationCommand::RunSteerQueued {
                thread_id,
                run_id,
                target_run_id,
                ..
            } => {
                let run = find_run(state, thread_id, run_id)?;
                if run.status == RunStatus::Steering {
                    return Ok(CommandDecision::default());
                }
                if run.status != RunStatus::Queued {
                    return Err(CommandRejection::RunNotQueued);
                }
                if state.active_run().is_none_or(|active| {
                    active.id != *target_run_id || active.status != RunStatus::Running
                }) {
                    return Ok(CommandDecision::default());
                }
                let message_id = run
                    .trigger_message_id
                    .clone()
                    .ok_or(CommandRejection::RunNotSteerable)?;
                Ok(CommandDecision {
                    events: vec![],
                    effects: vec![EffectIntent::SteerProviderTurn {
                        thread_id: thread_id.clone(),
                        run_id: run_id.clone(),
                        target_run_id: target_run_id.clone(),
                        message_id,
                    }],
                })
            }
            OrchestrationCommand::RunEditQueued {
                thread_id,
                run_id,
                text,
                ..
            } => edit_queued_run(state, thread_id, run_id, text, now),
            OrchestrationCommand::ProviderTurnPreparing {
                thread_id, run_id, ..
            } => {
                let mut run = find_run(state, thread_id, run_id)?.clone();
                if run.status != RunStatus::Queued {
                    return Err(CommandRejection::RunNotQueued);
                }
                if state.active_run().is_none_or(|first| first.id != *run_id) {
                    return Err(CommandRejection::RunNotFirst);
                }
                // A commit accepted while this turn was queued owns the
                // checkout until it settles, even when the worker claimed
                // the turn before the commit was requested. Commits refuse
                // a turn that got this far, so the two never overlap.
                if state.git_operations.iter().any(|operation| {
                    matches!(operation.action, GitAction::Commit { .. })
                        && !operation.status.is_terminal()
                }) {
                    return Err(CommandRejection::GitOperationInFlight);
                }
                run.status = RunStatus::Preparing;
                let mut events = vec![DomainEvent::new(
                    thread_id.clone(),
                    Some(run_id.clone()),
                    now,
                    DomainEventKind::RunUpdated { run },
                )];
                // The prompt joins the transcript after the previous turn's final items.
                if let Some(item) = user_item(state, run_id) {
                    let mut item = item.clone();
                    item.ordinal = state.next_item_ordinal();
                    item.updated_at = now;
                    events.push(DomainEvent::new(
                        thread_id.clone(),
                        Some(run_id.clone()),
                        now,
                        DomainEventKind::TurnItemUpdated { item },
                    ));
                }
                Ok(CommandDecision {
                    events,
                    effects: vec![],
                })
            }
            OrchestrationCommand::ProviderSteerStarted {
                thread_id,
                run_id,
                target_run_id,
                ..
            } => {
                let mut run = find_run(state, thread_id, run_id)?.clone();
                if run.status != RunStatus::Queued {
                    return Err(CommandRejection::RunNotQueued);
                }
                if state.active_run().is_none_or(|active| {
                    active.id != *target_run_id || active.status != RunStatus::Running
                }) {
                    return Err(CommandRejection::RunNotSteerable);
                }
                run.status = RunStatus::Steering;
                Ok(run_decision(run, now))
            }
            OrchestrationCommand::ProviderSteerSettled {
                thread_id,
                run_id,
                target_run_id,
                outcome,
                ..
            } => {
                let run = find_run(state, thread_id, run_id)?;
                if run.status != RunStatus::Steering {
                    return Err(CommandRejection::RunNotSteerable);
                }
                settle_steer(state, run, target_run_id, outcome, now)
            }
            OrchestrationCommand::ProviderTurnStarted {
                thread_id, run_id, ..
            } => {
                let mut run = find_run(state, thread_id, run_id)?.clone();
                if run.status.is_terminal() {
                    return Err(CommandRejection::RunAlreadyTerminal);
                }
                if run.started_at.is_some() {
                    return Ok(CommandDecision::default());
                }
                let title_revision = run
                    .trigger_message_id
                    .is_some()
                    .then(|| completed_user_turns(state, run_id))
                    .filter(|revision| *revision == 1);
                let effects = if run.status == RunStatus::Interrupting {
                    vec![interrupt_effect(&run)]
                } else {
                    run.status = RunStatus::Running;
                    vec![]
                };
                run.started_at = Some(now);
                let mut decision = CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        Some(run_id.clone()),
                        now,
                        DomainEventKind::RunUpdated { run },
                    )],
                    effects,
                };
                if let Some(revision) = title_revision {
                    schedule_title_generation(
                        state,
                        thread_id,
                        run_id,
                        revision,
                        now,
                        &mut decision,
                    );
                }
                Ok(decision)
            }
            OrchestrationCommand::ProviderAssistantMessage {
                thread_id,
                run_id,
                message_id,
                text,
                delta,
                stream_timing,
                ..
            } => {
                if find_run(state, thread_id, run_id)?.status.is_terminal() {
                    return Err(CommandRejection::RunAlreadyTerminal);
                }
                let existing = state
                    .messages
                    .iter()
                    .find(|message| message.id == *message_id);
                let mut message = existing.cloned().unwrap_or_else(|| Message {
                    id: message_id.clone(),
                    thread_id: thread_id.clone(),
                    run_id: Some(run_id.clone()),
                    role: MessageRole::Assistant,
                    text: String::new(),
                    attachments: vec![],
                    status: MessageStatus::Streaming,
                    created_at: now,
                    updated_at: now,
                });
                if *delta {
                    message.text.push_str(text);
                } else {
                    message.text = text.clone();
                }
                message.updated_at = now;

                // Each assistant message owns one timeline item so text that
                // arrives between tool calls keeps its position in the turn.
                let existing_item = state.turn_items.iter().find(|item| {
                    item.kind == TurnItemKind::AssistantMessage
                        && item
                            .payload
                            .as_ref()
                            .and_then(|payload| payload.get("message_id"))
                            .and_then(Value::as_str)
                            == Some(message_id.as_str())
                });
                let mut payload = serde_json::json!({ "message_id": message_id });
                let timing = (*stream_timing)
                    .or_else(|| existing_item.filter(|_| *delta)?.assistant_stream_timing());
                if let Some(timing) = timing {
                    payload["stream_timing"] = serde_json::json!(timing);
                }
                let item = TurnItem {
                    id: existing_item
                        .map(|item| item.id.clone())
                        .unwrap_or_else(TurnItemId::new),
                    thread_id: thread_id.clone(),
                    run_id: Some(run_id.clone()),
                    ordinal: existing_item
                        .map(|item| item.ordinal)
                        .unwrap_or_else(|| state.next_item_ordinal()),
                    kind: TurnItemKind::AssistantMessage,
                    status: TurnItemStatus::Streaming,
                    title: None,
                    text: Some(message.text.clone()),
                    payload: Some(payload),
                    created_at: existing_item.map(|item| item.created_at).unwrap_or(now),
                    updated_at: now,
                };

                Ok(CommandDecision {
                    events: vec![
                        DomainEvent::new(
                            thread_id.clone(),
                            Some(run_id.clone()),
                            now,
                            DomainEventKind::MessageUpdated { message },
                        ),
                        DomainEvent::new(
                            thread_id.clone(),
                            Some(run_id.clone()),
                            now,
                            DomainEventKind::TurnItemUpdated { item },
                        ),
                    ],
                    effects: vec![],
                })
            }
            OrchestrationCommand::ProviderPermissionRequest {
                thread_id,
                run_id,
                request_id,
                kind,
                prompt,
                payload,
                ..
            } => {
                let run = find_run(state, thread_id, run_id)?;
                if state
                    .runtime_requests
                    .iter()
                    .any(|request| request.id == *request_id)
                {
                    return Err(CommandRejection::RuntimeRequestMissing);
                }
                let cancelled = run.status.is_terminal() || run.status == RunStatus::Interrupting;
                let is_question = *kind == ProviderRequestKind::UserInput;
                let request = RuntimeRequest {
                    id: request_id.clone(),
                    thread_id: thread_id.clone(),
                    run_id: Some(run_id.clone()),
                    kind: kind.clone(),
                    prompt: prompt.clone(),
                    payload: payload.clone(),
                    created_at: now,
                    resolved_at: cancelled.then_some(now),
                    decision: (cancelled && !is_question).then_some(PermissionDecision::Cancel),
                    input_status: (cancelled && is_question).then_some(InputStatus::Closed),
                };
                if is_question && !request.question_form().is_some_and(|form| form.is_valid()) {
                    return Err(CommandRejection::InvalidUserInput);
                }
                Ok(CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        Some(run_id.clone()),
                        now,
                        DomainEventKind::RuntimeRequestUpdated { request },
                    )],
                    effects: vec![],
                })
            }
            OrchestrationCommand::PermissionResolve {
                thread_id,
                request_id,
                decision,
                ..
            } => {
                let request = state
                    .runtime_requests
                    .iter()
                    .find(|request| {
                        request.id == *request_id
                            && request.thread_id == *thread_id
                            && request.resolved_at.is_none()
                            && request.kind != ProviderRequestKind::UserInput
                    })
                    .ok_or(CommandRejection::RuntimeRequestMissing)?;
                let mut request = request.clone();
                request.resolved_at = Some(now);
                request.decision = Some(decision.clone());
                let run_id = request.run_id.clone();
                Ok(CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        run_id,
                        now,
                        DomainEventKind::RuntimeRequestUpdated { request },
                    )],
                    effects: vec![],
                })
            }
            OrchestrationCommand::UserInputResolve {
                thread_id,
                request_id,
                answers,
                ..
            } => {
                let mut request = input_request(state, thread_id, request_id)?.clone();
                if request.resolved_at.is_some() {
                    return Err(CommandRejection::RuntimeRequestMissing);
                }
                let form = request
                    .question_form()
                    .ok_or(CommandRejection::InvalidUserInput)?;
                if answers
                    .as_ref()
                    .is_some_and(|answers| !form.accepts(answers))
                {
                    return Err(CommandRejection::InvalidUserInput);
                }
                let run_id = request.run_id.clone().ok_or(CommandRejection::RunMissing)?;
                request.resolved_at = Some(now);
                request.input_status = Some(InputStatus::Sending);
                Ok(CommandDecision {
                    events: vec![input_event(request, now)],
                    effects: vec![EffectIntent::DeliverUserInput {
                        thread_id: thread_id.clone(),
                        run_id,
                        request_id: request_id.clone(),
                    }],
                })
            }
            OrchestrationCommand::ProviderUserInputClosed {
                thread_id,
                request_id,
                status,
                ..
            } => {
                let mut request = input_request(state, thread_id, request_id)?.clone();
                let status = match (request.input_status, status) {
                    (None, InputStatus::Closed) => InputStatus::Closed,
                    (Some(InputStatus::Sending), InputStatus::Closed) => InputStatus::Unconfirmed,
                    (Some(InputStatus::Sending), status) if *status != InputStatus::Sending => {
                        *status
                    }
                    _ => return Ok(CommandDecision::default()),
                };
                request.resolved_at.get_or_insert(now);
                request.input_status = Some(status);
                Ok(CommandDecision {
                    events: vec![input_event(request, now)],
                    effects: vec![],
                })
            }
            OrchestrationCommand::ProviderTurnItemUpdate {
                thread_id,
                run_id,
                item_id,
                kind,
                status,
                title,
                text,
                payload,
                append_text,
                ..
            } => {
                if find_run(state, thread_id, run_id)?.status.is_terminal() {
                    return Err(CommandRejection::RunAlreadyTerminal);
                }
                let existing = state
                    .turn_items
                    .iter()
                    .find(|item| item.id == *item_id && item.run_id.as_ref() == Some(run_id));
                let item = TurnItem {
                    id: item_id.clone(),
                    thread_id: thread_id.clone(),
                    run_id: Some(run_id.clone()),
                    ordinal: existing
                        .map(|item| item.ordinal)
                        .unwrap_or_else(|| state.next_item_ordinal()),
                    kind: kind.clone(),
                    status: status.clone(),
                    title: title
                        .clone()
                        .or_else(|| existing.and_then(|item| item.title.clone())),
                    text: match (text, existing.and_then(|item| item.text.as_ref())) {
                        (Some(text), Some(previous)) if *append_text => {
                            Some(format!("{previous}{text}"))
                        }
                        (Some(text), _) => Some(text.clone()),
                        (None, previous) => previous.cloned(),
                    },
                    payload: payload
                        .clone()
                        .or_else(|| existing.and_then(|item| item.payload.clone())),
                    created_at: existing.map(|item| item.created_at).unwrap_or(now),
                    updated_at: now,
                };
                Ok(CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        Some(run_id.clone()),
                        now,
                        DomainEventKind::TurnItemUpdated { item },
                    )],
                    effects: vec![],
                })
            }
            OrchestrationCommand::ProviderTurnFinished {
                thread_id,
                run_id,
                status,
                error,
                ..
            } => {
                let mut run = find_run(state, thread_id, run_id)?.clone();
                if run.status.is_terminal() {
                    return Err(CommandRejection::RunAlreadyTerminal);
                }
                let pause_queue = *status != TerminalRunStatus::Completed
                    || run.status == RunStatus::Interrupting;
                run.status = (*status).into();
                run.completed_at = Some(now);
                run.error = error.clone();
                let user_triggered = run.trigger_message_id.is_some();

                let mut decision = CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        Some(run_id.clone()),
                        now,
                        DomainEventKind::RunUpdated { run },
                    )],
                    effects: vec![EffectIntent::CaptureCheckpoint {
                        thread_id: thread_id.clone(),
                        run_id: run_id.clone(),
                    }],
                };
                if *status == TerminalRunStatus::Completed && user_triggered {
                    let revision = completed_user_turns(state, run_id);
                    schedule_title_generation(
                        state,
                        thread_id,
                        run_id,
                        revision,
                        now,
                        &mut decision,
                    );
                }
                cancel_open_requests(state, run_id, now, &mut decision);
                if pause_queue {
                    pause_pending_queue(state, run_id, now, &mut decision);
                }

                for message in state.messages.iter().filter(|message| {
                    message.run_id.as_ref() == Some(run_id)
                        && message.status == MessageStatus::Streaming
                }) {
                    let mut message = message.clone();
                    message.status = match status {
                        TerminalRunStatus::Completed => MessageStatus::Completed,
                        TerminalRunStatus::Failed => MessageStatus::Failed,
                        TerminalRunStatus::Cancelled | TerminalRunStatus::Interrupted => {
                            MessageStatus::Cancelled
                        }
                    };
                    message.updated_at = now;
                    decision.events.push(DomainEvent::new(
                        thread_id.clone(),
                        Some(run_id.clone()),
                        now,
                        DomainEventKind::MessageUpdated { message },
                    ));
                }

                for item in state.turn_items.iter().filter(|item| {
                    item.run_id.as_ref() == Some(run_id) && item.status == TurnItemStatus::Streaming
                }) {
                    let mut item = item.clone();
                    item.status = match status {
                        TerminalRunStatus::Completed => TurnItemStatus::Completed,
                        TerminalRunStatus::Failed => TurnItemStatus::Failed,
                        TerminalRunStatus::Cancelled | TerminalRunStatus::Interrupted => {
                            TurnItemStatus::Cancelled
                        }
                    };
                    item.updated_at = now;
                    decision.events.push(DomainEvent::new(
                        thread_id.clone(),
                        Some(run_id.clone()),
                        now,
                        DomainEventKind::TurnItemUpdated { item },
                    ));
                }

                Ok(decision)
            }
            OrchestrationCommand::ProviderContextUsage {
                thread_id,
                run_id,
                provider_instance_id,
                usage,
                ..
            } => {
                find_run(state, thread_id, run_id)?;
                let current = existing_thread(state, thread_id)?;
                if current.model_selection.provider_instance_id != *provider_instance_id
                    || current.context_usage == Some(*usage)
                {
                    return Ok(CommandDecision::default());
                }
                // Usage is not activity: `updated_at` stays so the thread
                // keeps its place in recency-ordered lists.
                let mut thread = current.clone();
                thread.context_usage = Some(*usage);
                Ok(CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        None,
                        now,
                        DomainEventKind::ThreadUpdated { thread },
                    )],
                    effects: vec![],
                })
            }
            OrchestrationCommand::CheckpointCaptured {
                thread_id,
                run_id,
                capture,
                ..
            } => {
                find_run(state, thread_id, run_id)?;
                let status = if capture.error.is_some() {
                    CheckpointStatus::Failed
                } else {
                    CheckpointStatus::Completed
                };
                let checkpoint = Checkpoint {
                    id: CheckpointId::new(),
                    thread_id: thread_id.clone(),
                    run_id: run_id.clone(),
                    ordinal: state.next_checkpoint_ordinal(),
                    status,
                    commit_id: capture.commit_id.clone(),
                    parent_commit_id: capture.parent_commit_id.clone(),
                    files: capture.files.clone(),
                    diff: capture.diff.clone(),
                    error: capture.error.clone(),
                    created_at: now,
                };
                Ok(CommandDecision {
                    events: vec![DomainEvent::new(
                        thread_id.clone(),
                        Some(run_id.clone()),
                        now,
                        DomainEventKind::CheckpointUpdated { checkpoint },
                    )],
                    effects: vec![],
                })
            }
            OrchestrationCommand::GitOperationRequest {
                thread_id,
                operation_id,
                action,
                allow_default_branch,
                ..
            } => request_git_operation(
                state,
                thread_id,
                operation_id,
                action,
                *allow_default_branch,
                now,
            ),
            OrchestrationCommand::GitOperationStarted {
                thread_id,
                operation_id,
                head,
                ..
            } => {
                existing_thread(state, thread_id)?;
                let mut operation = git_operation(state, operation_id)?.clone();
                // A worker that restarted mid-operation starts it again; the
                // first HEAD it saw is the one that tells what already ran.
                operation.status = GitOperationStatus::Running;
                if operation.head_before.is_none() {
                    operation.head_before.clone_from(head);
                }
                operation.updated_at = now;
                Ok(git_decision(thread_id, operation, now, vec![]))
            }
            OrchestrationCommand::GitOperationSettled {
                thread_id,
                operation_id,
                result,
                ..
            } => {
                existing_thread(state, thread_id)?;
                let mut operation = git_operation(state, operation_id)?.clone();
                match result {
                    GitOperationResult::Succeeded(outcome) => {
                        operation.status = GitOperationStatus::Succeeded;
                        operation.outcome = Some(outcome.clone());
                    }
                    GitOperationResult::Failed(failure) => {
                        operation.status = GitOperationStatus::Failed;
                        operation.failure = Some(failure.clone());
                    }
                }
                operation.updated_at = now;
                operation.completed_at = Some(now);
                Ok(git_decision(thread_id, operation, now, vec![]))
            }
        }
    }
}

fn request_git_operation(
    state: &ThreadState,
    thread_id: &ThreadId,
    operation_id: &GitOperationId,
    action: &GitAction,
    allow_default_branch: bool,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let thread = existing_thread(state, thread_id)?;
    // A retried request names the operation it already started.
    if state.git_operations.iter().any(|op| op.id == *operation_id) {
        return Ok(CommandDecision::default());
    }
    if thread.archived_at.is_some() {
        return Err(CommandRejection::ThreadArchived);
    }
    if state
        .git_operations
        .iter()
        .any(|op| !op.status.is_terminal())
    {
        return Err(CommandRejection::GitOperationInFlight);
    }
    let action = match action {
        GitAction::Commit { message, paths } => {
            let message = message.trim();
            if message.is_empty() {
                return Err(CommandRejection::EmptyCommitMessage);
            }
            // Committing while the agent edits would record a half-made change.
            if state
                .runs
                .iter()
                .any(|run| run.status.is_active() && run.status != RunStatus::Queued)
            {
                return Err(CommandRejection::AgentWorking);
            }
            let mut paths = paths.clone();
            paths.sort();
            paths.dedup();
            GitAction::Commit {
                message: message.to_owned(),
                paths,
            }
        }
        GitAction::Push => GitAction::Push,
        GitAction::CreatePullRequest { title, body, draft } => {
            let title = title.trim();
            if title.is_empty() {
                return Err(CommandRejection::EmptyPullRequestTitle);
            }
            GitAction::CreatePullRequest {
                title: title.to_owned(),
                body: body.trim().to_owned(),
                draft: *draft,
            }
        }
    };
    let operation = GitOperation {
        id: operation_id.clone(),
        thread_id: thread_id.clone(),
        action,
        allow_default_branch,
        status: GitOperationStatus::Pending,
        head_before: None,
        outcome: None,
        failure: None,
        created_at: now,
        updated_at: now,
        completed_at: None,
    };
    Ok(git_decision(
        thread_id,
        operation,
        now,
        vec![EffectIntent::RunGitOperation {
            thread_id: thread_id.clone(),
            operation_id: operation_id.clone(),
        }],
    ))
}

/// An operation the worker may still report on.
fn git_operation<'a>(
    state: &'a ThreadState,
    operation_id: &GitOperationId,
) -> Result<&'a GitOperation, CommandRejection> {
    let operation = state
        .git_operations
        .iter()
        .find(|op| op.id == *operation_id)
        .ok_or(CommandRejection::GitOperationMissing)?;
    if operation.status.is_terminal() {
        return Err(CommandRejection::GitOperationFinished);
    }
    Ok(operation)
}

fn git_decision(
    thread_id: &ThreadId,
    operation: GitOperation,
    now: DateTime<Utc>,
    effects: Vec<EffectIntent>,
) -> CommandDecision {
    CommandDecision {
        events: vec![DomainEvent::new(
            thread_id.clone(),
            None,
            now,
            DomainEventKind::GitOperationUpdated { operation },
        )],
        effects,
    }
}

fn input_request<'a>(
    state: &'a ThreadState,
    thread_id: &ThreadId,
    request_id: &RuntimeRequestId,
) -> Result<&'a RuntimeRequest, CommandRejection> {
    state
        .runtime_requests
        .iter()
        .find(|request| {
            request.id == *request_id
                && request.thread_id == *thread_id
                && request.kind == ProviderRequestKind::UserInput
        })
        .ok_or(CommandRejection::RuntimeRequestMissing)
}

fn input_event(request: RuntimeRequest, now: DateTime<Utc>) -> DomainEvent {
    DomainEvent::new(
        request.thread_id.clone(),
        request.run_id.clone(),
        now,
        DomainEventKind::RuntimeRequestUpdated { request },
    )
}

/// Requests cannot outlive their turn.
fn cancel_open_requests(
    state: &ThreadState,
    run_id: &RunId,
    now: DateTime<Utc>,
    decision: &mut CommandDecision,
) {
    for request in state.runtime_requests.iter().filter(|request| {
        request.run_id.as_ref() == Some(run_id)
            && (request.resolved_at.is_none() || request.input_status == Some(InputStatus::Sending))
    }) {
        let mut request = request.clone();
        request.resolved_at.get_or_insert(now);
        if request.kind == ProviderRequestKind::UserInput {
            request.input_status = Some(if request.input_status == Some(InputStatus::Sending) {
                InputStatus::Unconfirmed
            } else {
                InputStatus::Closed
            });
        } else {
            request.decision = Some(PermissionDecision::Cancel);
        }
        decision.events.push(input_event(request, now));
    }
}

/// Schedules an isolated title job when this revision crosses a checkpoint.
/// The first revision is scheduled when its turn starts so a useful title is
/// not held hostage to a long-running coding task; later revisions still wait
/// for turns to settle before the transcript is summarized again.
fn schedule_title_generation(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    revision: u32,
    now: DateTime<Utc>,
    decision: &mut CommandDecision,
) {
    let Some(current) = &state.thread else {
        return;
    };
    let legacy_automatic =
        current.title_state.origin == ThreadTitleOrigin::Legacy && legacy_title_is_automatic(state);
    let eligible = current.title_state.origin == ThreadTitleOrigin::Automatic || legacy_automatic;
    if eligible
        && title_checkpoint_crossed(current.title_state.scheduled_revision, revision)
        && current.title_state.scheduled_revision < revision
        && current.title_state.generated_revision < revision
    {
        let mut thread = current.clone();
        thread.title_state.origin = ThreadTitleOrigin::Automatic;
        thread.title_state.scheduled_revision = revision;
        // Metadata-only write: do not treat scheduling as activity.
        thread.updated_at = current.updated_at;
        decision.events.push(DomainEvent::new(
            thread_id.clone(),
            Some(run_id.clone()),
            now,
            DomainEventKind::ThreadUpdated { thread },
        ));
        decision.effects.push(EffectIntent::GenerateThreadTitle {
            thread_id: thread_id.clone(),
            revision,
        });
    }
}

fn existing_thread<'a>(
    state: &'a ThreadState,
    thread_id: &ThreadId,
) -> Result<&'a Thread, CommandRejection> {
    state
        .thread
        .as_ref()
        .filter(|thread| thread.id == *thread_id)
        .ok_or(CommandRejection::ThreadMissing)
}

fn find_run<'a>(
    state: &'a ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
) -> Result<&'a Run, CommandRejection> {
    state
        .runs
        .iter()
        .find(|run| run.thread_id == *thread_id && run.id == *run_id)
        .ok_or(CommandRejection::RunMissing)
}

fn interrupt_effect(run: &Run) -> EffectIntent {
    EffectIntent::InterruptProviderTurn {
        thread_id: run.thread_id.clone(),
        run_id: run.id.clone(),
    }
}

fn user_item<'a>(state: &'a ThreadState, run_id: &RunId) -> Option<&'a TurnItem> {
    state
        .turn_items
        .iter()
        .find(|item| item.kind == TurnItemKind::UserMessage && item.run_id.as_ref() == Some(run_id))
}

fn run_decision(run: Run, now: DateTime<Utc>) -> CommandDecision {
    CommandDecision {
        events: vec![DomainEvent::new(
            run.thread_id.clone(),
            Some(run.id.clone()),
            now,
            DomainEventKind::RunUpdated { run },
        )],
        effects: vec![],
    }
}

fn settle_steer(
    state: &ThreadState,
    run: &Run,
    target: &RunId,
    outcome: &SteerOutcome,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let mut run = run.clone();
    let (message_status, item_status, destination) = match outcome {
        SteerOutcome::Queue => {
            run.status = RunStatus::Queued;
            return Ok(run_decision(run, now));
        }
        SteerOutcome::Delivered => {
            find_run(state, &run.thread_id, target)?;
            run.status = RunStatus::Completed;
            run.metadata
                .insert("steered_into".to_owned(), Value::String(target.to_string()));
            (
                MessageStatus::Completed,
                TurnItemStatus::Completed,
                target.clone(),
            )
        }
        SteerOutcome::Failed(error) => {
            run.status = RunStatus::Failed;
            run.error = Some(error.clone());
            (
                MessageStatus::Failed,
                TurnItemStatus::Failed,
                run.id.clone(),
            )
        }
    };
    run.completed_at = Some(now);
    Ok(settle_followup(
        state,
        run,
        destination,
        message_status,
        item_status,
        now,
    ))
}

/// A queued follow-up can change until a worker claims it. Once the run
/// leaves `Queued` the provider may already have the prompt, so the edit is
/// refused rather than silently diverging from what the agent received.
fn edit_queued_run(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    text: &str,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    if existing_thread(state, thread_id)?.archived_at.is_some() {
        return Err(CommandRejection::ThreadArchived);
    }
    let run = find_run(state, thread_id, run_id)?;
    match run.status {
        RunStatus::Queued => {}
        RunStatus::Steering => return Err(CommandRejection::SteerInFlight),
        status if status.is_terminal() => return Err(CommandRejection::RunAlreadyTerminal),
        _ => return Err(CommandRejection::RunNotQueued),
    }
    let mut message = run
        .trigger_message_id
        .as_ref()
        .and_then(|id| state.messages.iter().find(|message| message.id == *id))
        .cloned()
        .ok_or(CommandRejection::RunMissing)?;
    if text.trim().is_empty() && message.attachments.is_empty() {
        return Err(CommandRejection::EmptyMessage);
    }
    if message.text == text {
        return Ok(CommandDecision::default());
    }
    message.text = text.to_owned();
    message.updated_at = now;
    let mut events = vec![DomainEvent::new(
        thread_id.clone(),
        Some(run_id.clone()),
        now,
        DomainEventKind::MessageUpdated { message },
    )];
    if let Some(item) = user_item(state, run_id) {
        let mut item = item.clone();
        item.text = Some(text.to_owned());
        item.updated_at = now;
        events.push(DomainEvent::new(
            thread_id.clone(),
            Some(run_id.clone()),
            now,
            DomainEventKind::TurnItemUpdated { item },
        ));
    }
    Ok(CommandDecision {
        events,
        effects: vec![],
    })
}

fn cancel_queued_run(state: &ThreadState, run: &Run, now: DateTime<Utc>) -> CommandDecision {
    let mut run = run.clone();
    run.status = RunStatus::Cancelled;
    run.completed_at = Some(now);
    let run_id = run.id.clone();
    let mut decision = settle_followup(
        state,
        run,
        run_id.clone(),
        MessageStatus::Cancelled,
        TurnItemStatus::Cancelled,
        now,
    );
    cancel_open_requests(state, &run_id, now, &mut decision);
    decision
}

fn has_pending_followups(state: &ThreadState, except: &RunId) -> bool {
    state.runs.iter().any(|run| {
        run.id != *except && matches!(run.status, RunStatus::Queued | RunStatus::Steering)
    })
}

fn pause_pending_queue(
    state: &ThreadState,
    run_id: &RunId,
    now: DateTime<Utc>,
    decision: &mut CommandDecision,
) {
    if has_pending_followups(state, run_id) {
        decision.events.extend(queue_state_event(state, true, now));
    }
}

fn queue_state_event(state: &ThreadState, paused: bool, now: DateTime<Utc>) -> Option<DomainEvent> {
    let mut thread = state
        .thread
        .as_ref()
        .filter(|thread| thread.queue_paused != paused)?
        .clone();
    thread.queue_paused = paused;
    thread.updated_at = now;
    Some(DomainEvent::new(
        thread.id.clone(),
        None,
        now,
        DomainEventKind::ThreadUpdated { thread },
    ))
}

fn settle_followup(
    state: &ThreadState,
    run: Run,
    destination: RunId,
    message_status: MessageStatus,
    item_status: TurnItemStatus,
    now: DateTime<Utc>,
) -> CommandDecision {
    let mut kinds = Vec::with_capacity(3);
    if let Some(message) = state
        .messages
        .iter()
        .find(|message| Some(&message.id) == run.trigger_message_id.as_ref())
    {
        let mut message = message.clone();
        message.status = message_status;
        message.run_id = Some(destination.clone());
        message.updated_at = now;
        kinds.push(DomainEventKind::MessageUpdated { message });
    }
    if let Some(item) = user_item(state, &run.id) {
        let mut item = item.clone();
        item.status = item_status;
        item.run_id = Some(destination.clone());
        item.updated_at = now;
        kinds.push(DomainEventKind::TurnItemUpdated { item });
    }
    let thread_id = run.thread_id.clone();
    let run_id = run.id.clone();
    kinds.push(DomainEventKind::RunUpdated { run });
    let events = kinds.into_iter().map(|kind| {
        let event_run = if matches!(kind, DomainEventKind::RunUpdated { .. }) {
            &run_id
        } else {
            &destination
        };
        DomainEvent::new(thread_id.clone(), Some(event_run.clone()), now, kind)
    });
    let unpause = (!has_pending_followups(state, &run_id))
        .then(|| queue_state_event(state, false, now))
        .flatten();
    CommandDecision {
        events: events.chain(unpause).collect(),
        effects: vec![],
    }
}

fn queued_user_turn(
    state: &ThreadState,
    thread_id: ThreadId,
    message_id: MessageId,
    text: String,
    attachments: Vec<crate::domain::Attachment>,
    now: DateTime<Utc>,
) -> (Message, TurnItem, Run) {
    let run_id = RunId::new();
    let payload = (!attachments.is_empty()).then(|| serde_json::json!({"message_id": message_id}));
    let message = Message {
        id: message_id.clone(),
        thread_id: thread_id.clone(),
        run_id: Some(run_id.clone()),
        role: MessageRole::User,
        text: text.clone(),
        attachments,
        status: MessageStatus::Completed,
        created_at: now,
        updated_at: now,
    };
    let item = TurnItem {
        id: TurnItemId::new(),
        thread_id: thread_id.clone(),
        run_id: Some(run_id.clone()),
        ordinal: state.next_item_ordinal(),
        kind: TurnItemKind::UserMessage,
        status: TurnItemStatus::Completed,
        title: None,
        text: Some(text),
        payload,
        created_at: now,
        updated_at: now,
    };
    let run = Run {
        id: run_id,
        thread_id,
        ordinal: state.next_run_ordinal(),
        status: RunStatus::Queued,
        trigger_message_id: Some(message_id),
        root_node_id: None,
        created_at: now,
        started_at: None,
        completed_at: None,
        error: None,
        metadata: Default::default(),
    };
    (message, item, run)
}

fn push_user_turn(
    decision: &mut CommandDecision,
    message: Message,
    item: TurnItem,
    run: Run,
    now: DateTime<Utc>,
) {
    let thread_id = run.thread_id.clone();
    let run_id = run.id.clone();
    let message_id = message.id.clone();
    decision.events.push(DomainEvent::new(
        thread_id.clone(),
        Some(run_id.clone()),
        now,
        DomainEventKind::MessageUpdated { message },
    ));
    decision.events.push(DomainEvent::new(
        thread_id.clone(),
        Some(run_id.clone()),
        now,
        DomainEventKind::TurnItemUpdated { item },
    ));
    decision.events.push(DomainEvent::new(
        thread_id.clone(),
        Some(run_id.clone()),
        now,
        DomainEventKind::RunUpdated { run },
    ));
    decision.effects.push(EffectIntent::StartProviderTurn {
        thread_id,
        run_id,
        message_id,
    });
}
