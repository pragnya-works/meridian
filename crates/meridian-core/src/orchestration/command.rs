//! Everything that can be asked of a thread, by a user or by the workers that
//! report what an agent, a snapshot or a Git operation did.

use super::{MessageInput, SteerOutcome, TerminalRunStatus};
use crate::domain::{
    AgentSession, AssistantStreamTiming, Attachment, CheckpointCapture, ContextUsage,
    InteractionMode, ModelSelection, PermissionDecision, ProviderRequestKind, RuntimeMode,
    TurnItemKind, TurnItemStatus,
};
use crate::git::{GitAction, GitOperationResult};
use crate::ids::{
    CheckpointId, CommandId, GitOperationId, MessageId, ProjectId, RunId, RuntimeRequestId,
    ThreadId, TurnItemId,
};
use crate::revert::{KeptFile, RepositorySnapshot, RevertResult};
use crate::user_input::{Answers, InputStatus};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    /// Permanently removes a thread, archived or not, as part of deleting
    /// its project. The thread must belong to `project_id` and be idle.
    ProjectThreadDelete {
        command_id: CommandId,
        thread_id: ThreadId,
        project_id: ProjectId,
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
    /// The agent took this turn in the session it calls `session_id`.
    /// Reports from a provider the thread no longer uses are ignored.
    ProviderSessionBound {
        command_id: CommandId,
        thread_id: ThreadId,
        session: AgentSession,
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
        /// The tool call that launched the sub-agent asking, if one asks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_item_id: Option<TurnItemId>,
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
        /// The tool call that launched the sub-agent this item belongs to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_item_id: Option<TurnItemId>,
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
    /// A user takes back what one turn and every later one did to files.
    /// `plan` names the preview they confirmed.
    CheckpointRevertRequest {
        command_id: CommandId,
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
        plan: String,
    },
    CheckpointRevertUndo {
        command_id: CommandId,
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
    },
    /// The worker recorded the files as they are and is about to write them.
    CheckpointRevertStarted {
        command_id: CommandId,
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
        repositories: Vec<RepositorySnapshot>,
        /// Files the plan already leaves alone.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        kept: Vec<KeptFile>,
    },
    CheckpointRevertSettled {
        command_id: CommandId,
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
        result: RevertResult,
    },
    /// A user stops one sub-agent and those below it; the turn goes on.
    /// `item_id` is the tool call that launched it.
    SubAgentStop {
        command_id: CommandId,
        thread_id: ThreadId,
        item_id: TurnItemId,
    },
    SubAgentStopFailed {
        command_id: CommandId,
        thread_id: ThreadId,
        item_id: TurnItemId,
        error: String,
    },
    /// A user writes to one sub-agent while it works. `message_id` is the
    /// item the message gets, chosen by the client.
    SubAgentMessage {
        command_id: CommandId,
        thread_id: ThreadId,
        item_id: TurnItemId,
        message_id: TurnItemId,
        text: String,
    },
    /// Whether the message `item_id` reached its sub-agent.
    SubAgentMessageSettled {
        command_id: CommandId,
        thread_id: ThreadId,
        item_id: TurnItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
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
            | Self::ProjectThreadDelete { command_id, .. }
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
            | Self::ProviderSessionBound { command_id, .. }
            | Self::ProviderAssistantMessage { command_id, .. }
            | Self::ProviderPermissionRequest { command_id, .. }
            | Self::PermissionResolve { command_id, .. }
            | Self::UserInputResolve { command_id, .. }
            | Self::ProviderUserInputClosed { command_id, .. }
            | Self::ProviderTurnItemUpdate { command_id, .. }
            | Self::ProviderTurnFinished { command_id, .. }
            | Self::ProviderContextUsage { command_id, .. }
            | Self::CheckpointCaptured { command_id, .. }
            | Self::CheckpointRevertRequest { command_id, .. }
            | Self::CheckpointRevertUndo { command_id, .. }
            | Self::CheckpointRevertStarted { command_id, .. }
            | Self::CheckpointRevertSettled { command_id, .. }
            | Self::SubAgentStop { command_id, .. }
            | Self::SubAgentStopFailed { command_id, .. }
            | Self::SubAgentMessage { command_id, .. }
            | Self::SubAgentMessageSettled { command_id, .. }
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
            | Self::ProjectThreadDelete { thread_id, .. }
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
            | Self::ProviderSessionBound { thread_id, .. }
            | Self::ProviderAssistantMessage { thread_id, .. }
            | Self::ProviderPermissionRequest { thread_id, .. }
            | Self::PermissionResolve { thread_id, .. }
            | Self::UserInputResolve { thread_id, .. }
            | Self::ProviderUserInputClosed { thread_id, .. }
            | Self::ProviderTurnItemUpdate { thread_id, .. }
            | Self::ProviderTurnFinished { thread_id, .. }
            | Self::ProviderContextUsage { thread_id, .. }
            | Self::CheckpointCaptured { thread_id, .. }
            | Self::CheckpointRevertRequest { thread_id, .. }
            | Self::CheckpointRevertUndo { thread_id, .. }
            | Self::CheckpointRevertStarted { thread_id, .. }
            | Self::CheckpointRevertSettled { thread_id, .. }
            | Self::SubAgentStop { thread_id, .. }
            | Self::SubAgentStopFailed { thread_id, .. }
            | Self::SubAgentMessage { thread_id, .. }
            | Self::SubAgentMessageSettled { thread_id, .. }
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
            Self::ProjectThreadDelete { .. } => "project.delete-thread",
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
            Self::ProviderSessionBound { .. } => "provider.session-bound",
            Self::ProviderAssistantMessage { .. } => "provider.assistant-message",
            Self::ProviderPermissionRequest { .. } => "provider.permission-request",
            Self::PermissionResolve { .. } => "permission.resolve",
            Self::UserInputResolve { .. } => "user-input.resolve",
            Self::ProviderUserInputClosed { .. } => "provider.user-input-closed",
            Self::ProviderTurnItemUpdate { .. } => "provider.turn-item-update",
            Self::ProviderTurnFinished { .. } => "provider.turn-finished",
            Self::ProviderContextUsage { .. } => "provider.context-usage",
            Self::CheckpointCaptured { .. } => "checkpoint.captured",
            Self::CheckpointRevertRequest { .. } => "checkpoint.revert",
            Self::CheckpointRevertUndo { .. } => "checkpoint.undo-revert",
            Self::CheckpointRevertStarted { .. } => "checkpoint.revert-started",
            Self::CheckpointRevertSettled { .. } => "checkpoint.revert-settled",
            Self::SubAgentStop { .. } => "sub-agent.stop",
            Self::SubAgentStopFailed { .. } => "sub-agent.stop-failed",
            Self::SubAgentMessage { .. } => "sub-agent.message",
            Self::SubAgentMessageSettled { .. } => "sub-agent.message-settled",
            Self::GitOperationRequest { .. } => "git.request",
            Self::GitOperationStarted { .. } => "git.started",
            Self::GitOperationSettled { .. } => "git.settled",
        }
    }
}
