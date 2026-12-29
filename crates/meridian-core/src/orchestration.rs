mod agent;
mod checkpoints;
mod command;
mod decision;
mod delete;
mod events;
mod fork;
mod git_operations;
mod provider_items;
mod queue;
mod records;
mod requests;
mod reverts;
mod rewind;
mod sub_agents;
mod threads;
mod turns;

pub use crate::domain::CheckpointCapture;
use crate::domain::{RunStatus, Thread, ThreadState};
use crate::ids::{MessageId, ThreadId};
use checkpoints::record_checkpoint;
use chrono::{DateTime, Utc};
pub use command::OrchestrationCommand;
pub use decision::{CommandDecision, CommandRejection, Inherited, InheritedMessage};
pub use events::{
    DomainEvent, DomainEventKind, EffectIntent, SteerOutcome, SubAgentMessageOutcome,
    TerminalRunStatus,
};
pub use fork::ForkPoint;
use git_operations::{request_git_operation, settle_git_operation, start_git_operation};
use queue::{
    cancel_waiting_run, edit_queued_run, push_user_turn, queue_state_event, queued_user_turn,
    steer_queued_run,
};
pub(crate) use records::put;
pub use records::{Record, find};
use requests::{close_user_input, resolve_permission, resolve_user_input};
pub use rewind::RewindFiles;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use threads::{
    NewThread, ThreadChange, accept_generated_title, archive_thread, create_thread,
    record_context_usage, update_thread,
};
use turns::{finish_steer, finish_turn, interrupt_run, prepare_turn, start_steer, start_turn};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageInput {
    pub message_id: MessageId,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::domain::Attachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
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
        let turn = |thread_id| rewind::Turn {
            state,
            thread_id,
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
            } => create_thread(
                state,
                thread_id,
                NewThread {
                    project_id,
                    title,
                    model_selection,
                    runtime_mode,
                    interaction_mode,
                    branch: branch.as_deref(),
                    worktree_path: worktree_path.as_deref(),
                    worktree_isolation: *worktree_isolation,
                    initial_message: initial_message.as_ref(),
                },
                now,
            ),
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
            } => update_thread(
                state,
                thread_id,
                ThreadChange {
                    title: title.as_deref(),
                    model_selection: model_selection.as_ref(),
                    runtime_mode: runtime_mode.as_ref(),
                    interaction_mode: interaction_mode.as_ref(),
                    worktree_isolation: *worktree_isolation,
                    branch: branch.as_deref(),
                    worktree_path: worktree_path.as_deref(),
                },
                now,
            ),
            OrchestrationCommand::ThreadTitleGenerated {
                thread_id,
                revision,
                title,
                ..
            } => accept_generated_title(state, thread_id, *revision, title, now),
            OrchestrationCommand::ThreadArchive {
                thread_id,
                archived,
                ..
            } => archive_thread(state, thread_id, *archived, now),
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
            OrchestrationCommand::ThreadFork {
                thread_id,
                fork_id,
                point,
                ..
            } => fork::fork_thread(state, thread_id, fork_id, point, now),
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
                if state.is_rewinding() {
                    return Err(CommandRejection::RewindInFlight);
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
                rewind::keep(turn(thread_id), &mut decision);
                Ok(decision)
            }
            OrchestrationCommand::RunInterrupt {
                thread_id,
                run_id,
                reason,
                ..
            } => interrupt_run(state, thread_id, run_id, reason.as_deref(), now),
            OrchestrationCommand::RunCancelQueued {
                thread_id, run_id, ..
            } => cancel_waiting_run(state, thread_id, run_id, now),
            OrchestrationCommand::QueueResume { thread_id, .. } => {
                existing_thread(state, thread_id)?;
                Ok(CommandDecision {
                    events: queue_state_event(state, false, now).into_iter().collect(),
                    ..CommandDecision::default()
                })
            }
            OrchestrationCommand::RunSteerQueued {
                thread_id,
                run_id,
                target_run_id,
                ..
            } => steer_queued_run(state, thread_id, run_id, target_run_id),
            OrchestrationCommand::RunEditQueued {
                thread_id,
                run_id,
                text,
                ..
            } => edit_queued_run(state, thread_id, run_id, text, now),
            OrchestrationCommand::ProviderTurnPreparing {
                thread_id, run_id, ..
            } => prepare_turn(state, thread_id, run_id, now),
            OrchestrationCommand::ProviderSteerStarted {
                thread_id,
                run_id,
                target_run_id,
                ..
            } => start_steer(state, thread_id, run_id, target_run_id, now),
            OrchestrationCommand::ProviderSteerSettled {
                thread_id,
                run_id,
                target_run_id,
                outcome,
                ..
            } => finish_steer(state, thread_id, run_id, target_run_id, outcome, now),
            OrchestrationCommand::ProviderTurnStarted {
                thread_id, run_id, ..
            } => start_turn(state, thread_id, run_id, now),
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
            } => resolve_permission(state, thread_id, request_id, decision, now),
            OrchestrationCommand::UserInputResolve {
                thread_id,
                request_id,
                answers,
                ..
            } => resolve_user_input(state, thread_id, request_id, answers.as_ref(), now),
            OrchestrationCommand::ProviderUserInputClosed {
                thread_id,
                request_id,
                status,
                ..
            } => close_user_input(state, thread_id, request_id, *status, now),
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
            } => finish_turn(state, thread_id, run_id, *status, error.as_deref(), now),
            OrchestrationCommand::ProviderContextUsage {
                thread_id,
                run_id,
                provider_instance_id,
                usage,
                ..
            } => record_context_usage(state, thread_id, run_id, provider_instance_id, *usage, now),
            OrchestrationCommand::CheckpointCaptured {
                thread_id,
                run_id,
                capture,
                ..
            } => record_checkpoint(state, thread_id, run_id, capture, now),
            OrchestrationCommand::CheckpointRevertRequest {
                thread_id,
                checkpoint_id,
                plan,
                ..
            } => reverts::request(revert_of(thread_id, checkpoint_id), plan),
            OrchestrationCommand::ThreadRewind {
                command_id,
                thread_id,
                run_id,
                files,
            } => rewind::rewind(turn(thread_id), command_id, run_id, files.as_ref()),
            OrchestrationCommand::ThreadRewindUndo {
                thread_id,
                rewind_id,
                ..
            } => rewind::undo(turn(thread_id), rewind_id),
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
            } => start_git_operation(state, thread_id, operation_id, head.as_ref(), now),
            OrchestrationCommand::GitOperationSettled {
                thread_id,
                operation_id,
                result,
                ..
            } => settle_git_operation(state, thread_id, operation_id, result, now),
        }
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
