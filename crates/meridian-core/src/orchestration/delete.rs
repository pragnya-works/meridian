//! Decisions that remove a thread and everything recorded for it.

use super::{
    CommandDecision, CommandRejection, DomainEvent, DomainEventKind, EffectIntent, existing_thread,
};
use crate::domain::{Thread, ThreadState};
use crate::ids::{ProjectId, ThreadId};
use chrono::{DateTime, Utc};

/// A user or retention delete of one thread. Only archived threads qualify.
/// With `archived_before`, a thread that is no longer archived, or was
/// archived after that time, is kept.
pub(super) fn archived_thread(
    state: &ThreadState,
    thread_id: &ThreadId,
    archived_before: Option<&DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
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
    Ok(deletion(state, thread, vec![], now))
}

/// Deleting a project removes each of its threads, archived or not. Archiving
/// already released an archived thread's provider session; an open thread's
/// session is released before its files go.
pub(super) fn project_thread(
    state: &ThreadState,
    thread_id: &ThreadId,
    project_id: &ProjectId,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let thread = existing_thread(state, thread_id)?;
    if thread.project_id != *project_id {
        return Err(CommandRejection::ThreadMissing);
    }
    if state.active_run().is_some() {
        return Err(CommandRejection::ThreadBusy);
    }
    // A commit or push still running would race the worktree's removal.
    if state
        .git_operations
        .iter()
        .any(|operation| !operation.status.is_terminal())
    {
        return Err(CommandRejection::GitOperationInFlight);
    }
    if state.is_reverting() {
        return Err(CommandRejection::RevertInFlight);
    }
    let close_session = thread
        .archived_at
        .is_none()
        .then(|| EffectIntent::CloseProviderSession {
            thread_id: thread_id.clone(),
            provider_instance_id: thread.model_selection.provider_instance_id.clone(),
        });
    Ok(deletion(
        state,
        thread,
        close_session.into_iter().collect(),
        now,
    ))
}

/// The deletion event, then `before`, then file cleanup. The outbox runs
/// file cleanup only after every earlier effect for the thread finished.
fn deletion(
    state: &ThreadState,
    thread: &Thread,
    mut effects: Vec<EffectIntent>,
    now: DateTime<Utc>,
) -> CommandDecision {
    effects.push(EffectIntent::DeleteThreadFiles {
        thread_id: thread.id.clone(),
        project_id: thread.project_id.clone(),
        worktree_path: thread.worktree_path.clone(),
        attachment_message_ids: state
            .messages
            .iter()
            .filter(|message| !message.attachments.is_empty())
            .map(|message| message.id.clone())
            .collect(),
    });
    CommandDecision {
        events: vec![DomainEvent::new(
            thread.id.clone(),
            None,
            now,
            DomainEventKind::ThreadDeleted,
        )],
        effects,
    }
}
