use super::CheckpointCapture;
use super::decision::{CommandDecision, CommandRejection};
use super::events::{DomainEvent, DomainEventKind};
use crate::domain::{Checkpoint, CheckpointStatus, ThreadState};
use crate::ids::{CheckpointId, RunId, ThreadId};
use chrono::{DateTime, Utc};

pub(super) fn record_checkpoint(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    capture: &CheckpointCapture,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    state
        .every_run()
        .find(|run| run.thread_id == *thread_id && run.id == *run_id)
        .ok_or(CommandRejection::RunMissing)?;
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
        ..CommandDecision::default()
    })
}
