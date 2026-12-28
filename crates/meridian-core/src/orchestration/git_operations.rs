use super::decision::{CommandDecision, CommandRejection};
use super::events::{DomainEvent, DomainEventKind, EffectIntent};
use super::existing_thread;
use crate::domain::{RunStatus, ThreadState};
use crate::git::GitOperationResult;
use crate::git::{GitAction, GitOperation, GitOperationStatus};
use crate::ids::{GitOperationId, ThreadId};
use chrono::{DateTime, Utc};

pub(super) fn request_git_operation(
    state: &ThreadState,
    thread_id: &ThreadId,
    operation_id: &GitOperationId,
    action: &GitAction,
    allow_default_branch: bool,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let thread = existing_thread(state, thread_id)?;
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
            if state
                .runs
                .iter()
                .any(|run| run.status.is_active() && run.status != RunStatus::Queued)
            {
                return Err(CommandRejection::AgentWorking);
            }
            if state.is_reverting() {
                return Err(CommandRejection::RevertInFlight);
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

pub(super) fn git_operation<'a>(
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

pub(super) fn git_decision(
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
        ..CommandDecision::default()
    }
}

pub(super) fn start_git_operation(
    state: &ThreadState,
    thread_id: &ThreadId,
    operation_id: &GitOperationId,
    head: Option<&String>,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    existing_thread(state, thread_id)?;
    let mut operation = git_operation(state, operation_id)?.clone();
    operation.status = GitOperationStatus::Running;
    if operation.head_before.is_none() {
        operation.head_before = head.cloned();
    }
    operation.updated_at = now;
    Ok(git_decision(thread_id, operation, now, vec![]))
}

pub(super) fn settle_git_operation(
    state: &ThreadState,
    thread_id: &ThreadId,
    operation_id: &GitOperationId,
    result: &GitOperationResult,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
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
