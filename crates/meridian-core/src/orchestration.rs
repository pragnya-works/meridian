pub use crate::domain::CheckpointCapture;
use crate::domain::{
    Checkpoint, CheckpointStatus, Message, MessageRole, MessageStatus, PermissionDecision,
    ProviderRequestKind, Run, RunStatus, RuntimeRequest, Thread, ThreadState, ThreadTitleOrigin,
    ThreadTitleState, TurnItem, TurnItemKind, TurnItemStatus,
};
use crate::git::{GitAction, GitOperation, GitOperationResult, GitOperationStatus};
use crate::ids::{
    CheckpointId, EventId, GitOperationId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId,
    TurnItemId,
};
use crate::title::{
    clean_generated_title, completed_user_turns, derived_initial_title, legacy_title_is_automatic,
    title_checkpoint_crossed, title_generation_due,
};
use crate::user_input::InputStatus;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

mod agent;
mod command;
mod delete;
mod git_operations;
mod provider_items;
mod reverts;
mod sub_agents;

pub use command::OrchestrationCommand;
use git_operations::{git_decision, git_operation, request_git_operation};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageInput {
    pub message_id: MessageId,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::domain::Attachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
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

/// What became of a message to a sub-agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubAgentMessageOutcome {
    Delivered,
    /// It did not arrive, so sending it again is safe.
    Refused(String),
    /// Nobody can tell. Sent again, it may arrive twice.
    Unconfirmed(String),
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
    /// Carries out the revert, or the undo, recorded on a checkpoint.
    RevertFiles {
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
    },
    /// Stops the sub-agent that the tool call `item_id` launched.
    StopSubAgent {
        thread_id: ThreadId,
        run_id: RunId,
        item_id: TurnItemId,
    },
    /// Delivers the item `message_id` to the sub-agent that `item_id` launched.
    MessageSubAgent {
        thread_id: ThreadId,
        run_id: RunId,
        item_id: TurnItemId,
        message_id: TurnItemId,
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
    #[error("the tool call that launched this sub-agent is not part of the turn")]
    ParentItemMissing,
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
    #[error("the agent is working; try again after the turn finishes")]
    AgentWorking,
    #[error("this sub-agent does not exist")]
    SubAgentMissing,
    #[error("this sub-agent is no longer working")]
    SubAgentNotWorking,
    #[error("another message was already sent under this id")]
    MessageIdTaken,
    #[error("the turn’s file snapshot does not exist")]
    CheckpointMissing,
    #[error("no file changes were recorded for this turn")]
    NothingToRevert,
    #[error("a revert already covers this turn; undo it first")]
    AlreadyReverted,
    #[error("files on this thread are still being reverted")]
    RevertInFlight,
    #[error("this revert is not running")]
    RevertNotRunning,
    #[error("there is no revert to undo")]
    NothingToUndo,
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
        let report = |thread_id, run_id| provider_items::Report {
            state,
            thread_id,
            run_id,
            now,
        };
        let sub_agent = |thread_id, item_id| sub_agents::Target {
            state,
            thread_id,
            item_id,
            now,
        };
        let revert_of = |thread_id, checkpoint_id| reverts::Target {
            state,
            thread_id,
            checkpoint_id,
            now,
        };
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
                    last_provider_instance_id: None,
                    agent_session: None,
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
                    effects.extend(agent::select(state, &mut thread, selection)?);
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
            } => delete::archived_thread(state, thread_id, archived_before.as_ref(), now),
            OrchestrationCommand::ProjectThreadDelete {
                thread_id,
                project_id,
                ..
            } => delete::project_thread(state, thread_id, project_id, now),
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
                if state.is_reverting() {
                    return Err(CommandRejection::RevertInFlight);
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
                agent::record_turn(state, now, &mut decision);
                Ok(decision)
            }
            OrchestrationCommand::ProviderSessionBound {
                thread_id, session, ..
            } => agent::bind_session(state, thread_id, session, now),
            OrchestrationCommand::ProviderAssistantMessage {
                thread_id,
                run_id,
                message_id,
                text,
                delta,
                stream_timing,
                ..
            } => provider_items::assistant_message(
                report(thread_id, run_id),
                message_id,
                text,
                *delta,
                *stream_timing,
            ),
            OrchestrationCommand::ProviderPermissionRequest {
                thread_id,
                run_id,
                request_id,
                parent_item_id,
                kind,
                prompt,
                payload,
                ..
            } => provider_items::permission_request(
                report(thread_id, run_id),
                provider_items::Ask {
                    request_id,
                    parent_item_id: parent_item_id.as_ref(),
                    kind,
                    prompt,
                    payload: payload.as_ref(),
                },
            ),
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
                parent_item_id,
                kind,
                status,
                title,
                text,
                payload,
                append_text,
                ..
            } => provider_items::turn_item(
                report(thread_id, run_id),
                provider_items::ItemUpdate {
                    item_id,
                    parent_item_id: parent_item_id.as_ref(),
                    kind,
                    status,
                    title: title.as_ref(),
                    text: text.as_ref(),
                    payload: payload.as_ref(),
                    append_text: *append_text,
                },
            ),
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

                for item in state
                    .turn_items
                    .iter()
                    .filter(|item| item.run_id.as_ref() == Some(run_id) && item.status.is_open())
                {
                    let mut item = item.clone();
                    item.status = match status {
                        // One still on its way did not arrive, unless the
                        // worker that has it reports otherwise.
                        _ if item.is_sub_agent_message() => TurnItemStatus::Cancelled,
                        TerminalRunStatus::Completed => TurnItemStatus::Completed,
                        TerminalRunStatus::Failed => TurnItemStatus::Failed,
                        TerminalRunStatus::Cancelled | TerminalRunStatus::Interrupted => {
                            TurnItemStatus::Cancelled
                        }
                    };
                    item.set_stop_requested(false);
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
                    folders: capture.folders.clone(),
                    repositories: capture.repositories.clone(),
                    workspace: capture.workspace.clone(),
                    revert: None,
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
            OrchestrationCommand::CheckpointRevertRequest {
                thread_id,
                checkpoint_id,
                plan,
                ..
            } => reverts::request(revert_of(thread_id, checkpoint_id), plan),
            OrchestrationCommand::CheckpointRevertUndo {
                thread_id,
                checkpoint_id,
                ..
            } => reverts::undo(revert_of(thread_id, checkpoint_id)),
            OrchestrationCommand::CheckpointRevertStarted {
                thread_id,
                checkpoint_id,
                repositories,
                kept,
                ..
            } => reverts::started(revert_of(thread_id, checkpoint_id), repositories, kept),
            OrchestrationCommand::CheckpointRevertSettled {
                thread_id,
                checkpoint_id,
                result,
                ..
            } => reverts::settled(revert_of(thread_id, checkpoint_id), result),
            OrchestrationCommand::SubAgentStop {
                thread_id, item_id, ..
            } => sub_agents::stop(sub_agent(thread_id, item_id)),
            OrchestrationCommand::SubAgentStopFailed {
                thread_id,
                item_id,
                error,
                ..
            } => sub_agents::stop_failed(sub_agent(thread_id, item_id), error),
            OrchestrationCommand::SubAgentMessage {
                thread_id,
                item_id,
                message_id,
                text,
                ..
            } => sub_agents::message(sub_agent(thread_id, item_id), message_id, text),
            OrchestrationCommand::SubAgentMessageSettled {
                thread_id,
                item_id,
                outcome,
                ..
            } => sub_agents::message_settled(sub_agent(thread_id, item_id), outcome),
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
    state.turn_items.iter().find(|item| {
        item.kind == TurnItemKind::UserMessage
            && !item.is_sub_agent_message()
            && item.run_id.as_ref() == Some(run_id)
    })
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
        parent_item_id: None,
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
