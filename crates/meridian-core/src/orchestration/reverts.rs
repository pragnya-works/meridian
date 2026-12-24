//! Reverts of what turns did to files, and undoing them. A revert lives on the
//! snapshot of the turn it starts at.

use super::{
    CommandDecision, CommandRejection, DomainEvent, DomainEventKind, EffectIntent, existing_thread,
};
use crate::domain::{Checkpoint, RunStatus, ThreadState};
use crate::git::GitAction;
use crate::ids::{CheckpointId, ThreadId};
use crate::revert::{FileRevert, KeptFile, RepositorySnapshot, RevertResult, RevertStatus};
use chrono::{DateTime, Utc};

/// The snapshot a command names, and when it was decided.
#[derive(Clone, Copy)]
pub(super) struct Target<'a> {
    pub state: &'a ThreadState,
    pub thread_id: &'a ThreadId,
    pub checkpoint_id: &'a CheckpointId,
    pub now: DateTime<Utc>,
}

impl<'a> Target<'a> {
    fn checkpoint(&self) -> Result<&'a Checkpoint, CommandRejection> {
        existing_thread(self.state, self.thread_id)?;
        self.state
            .checkpoints
            .iter()
            .find(|checkpoint| checkpoint.id == *self.checkpoint_id)
            .ok_or(CommandRejection::CheckpointMissing)
    }

    /// The snapshot, if its files may be written now.
    fn writable(&self) -> Result<&'a Checkpoint, CommandRejection> {
        let checkpoint = self.checkpoint()?;
        let thread = existing_thread(self.state, self.thread_id)?;
        if thread.archived_at.is_some() {
            return Err(CommandRejection::ThreadArchived);
        }
        if self.state.is_reverting() {
            return Err(CommandRejection::RevertInFlight);
        }
        // Queued follow-ups wait for the files; a turn past that point is
        // reading and writing them.
        if self
            .state
            .runs
            .iter()
            .any(|run| run.status.is_active() && run.status != RunStatus::Queued)
        {
            return Err(CommandRejection::AgentWorking);
        }
        if self.state.git_operations.iter().any(|operation| {
            matches!(operation.action, GitAction::Commit { .. }) && !operation.status.is_terminal()
        }) {
            return Err(CommandRejection::GitOperationInFlight);
        }
        Ok(checkpoint)
    }

    fn decide(&self, revert: FileRevert, start: bool) -> CommandDecision {
        let Ok(checkpoint) = self.checkpoint() else {
            return CommandDecision::default();
        };
        let mut checkpoint = checkpoint.clone();
        checkpoint.revert = Some(revert);
        let effect = EffectIntent::RevertFiles {
            thread_id: self.thread_id.clone(),
            checkpoint_id: self.checkpoint_id.clone(),
        };
        CommandDecision {
            events: vec![DomainEvent::new(
                self.thread_id.clone(),
                Some(checkpoint.run_id.clone()),
                self.now,
                DomainEventKind::CheckpointUpdated { checkpoint },
            )],
            effects: start.then_some(effect).into_iter().collect(),
        }
    }

    fn running(&self) -> Result<FileRevert, CommandRejection> {
        self.checkpoint()?
            .revert
            .clone()
            .filter(|revert| revert.status.is_running())
            .ok_or(CommandRejection::RevertNotRunning)
    }
}

pub(super) fn request(target: Target<'_>, plan: &str) -> Result<CommandDecision, CommandRejection> {
    let checkpoint = target.checkpoint()?;
    // A retried request names the plan it already started.
    if checkpoint.revert.as_ref().is_some_and(|revert| {
        revert.plan == plan
            && matches!(
                revert.status,
                RevertStatus::Reverting | RevertStatus::Reverted
            )
    }) {
        return Ok(CommandDecision::default());
    }
    target.writable()?;
    if !checkpoint.can_revert() {
        return Err(CommandRejection::NothingToRevert);
    }
    if target.state.reverted_by(checkpoint).is_some() {
        return Err(CommandRejection::AlreadyReverted);
    }
    Ok(target.decide(
        FileRevert {
            status: RevertStatus::Reverting,
            plan: plan.to_owned(),
            repositories: vec![],
            files: vec![],
            kept: vec![],
            error: None,
            requested_at: target.now,
            updated_at: target.now,
        },
        true,
    ))
}

pub(super) fn undo(target: Target<'_>) -> Result<CommandDecision, CommandRejection> {
    let checkpoint = target.checkpoint()?;
    let Some(revert) = &checkpoint.revert else {
        return Err(CommandRejection::NothingToUndo);
    };
    match revert.status {
        RevertStatus::Undoing | RevertStatus::Undone => return Ok(CommandDecision::default()),
        RevertStatus::Reverting => return Err(CommandRejection::RevertInFlight),
        RevertStatus::Failed => return Err(CommandRejection::NothingToUndo),
        RevertStatus::Reverted => {}
    }
    target.writable()?;
    // A later revert that starts further back has to be undone first: this
    // one's files are not what it left any more.
    if target
        .state
        .reverted_by(checkpoint)
        .is_some_and(|start| start.id != checkpoint.id)
    {
        return Err(CommandRejection::AlreadyReverted);
    }
    let mut revert = revert.clone();
    revert.status = RevertStatus::Undoing;
    revert.error = None;
    revert.updated_at = target.now;
    Ok(target.decide(revert, true))
}

/// The worker recorded the files as it found them and is about to write.
pub(super) fn started(
    target: Target<'_>,
    repositories: &[RepositorySnapshot],
    kept: &[KeptFile],
) -> Result<CommandDecision, CommandRejection> {
    let mut revert = target.running()?;
    if revert.status != RevertStatus::Reverting || !revert.repositories.is_empty() {
        return Err(CommandRejection::RevertNotRunning);
    }
    revert.repositories = repositories.to_vec();
    revert.kept = kept.to_vec();
    revert.updated_at = target.now;
    Ok(target.decide(revert, false))
}

pub(super) fn settled(
    target: Target<'_>,
    result: &RevertResult,
) -> Result<CommandDecision, CommandRejection> {
    let mut revert = target.running()?;
    let undoing = revert.status == RevertStatus::Undoing;
    let (failed, done) = if undoing {
        // The files are still as the revert left them.
        (RevertStatus::Reverted, RevertStatus::Undone)
    } else {
        (RevertStatus::Failed, RevertStatus::Reverted)
    };
    match result {
        RevertResult::Finished { files, kept } => {
            if undoing {
                revert.kept.clear();
            }
            revert.kept.extend(kept.iter().cloned());
            if files.is_empty() {
                revert.status = failed;
                revert.error = Some("None of the files could be changed.".to_owned());
            } else {
                revert.status = done;
                revert.files.clone_from(files);
            }
        }
        RevertResult::Failed { message } => {
            revert.status = failed;
            revert.error = Some(message.clone());
        }
    }
    revert.updated_at = target.now;
    Ok(target.decide(revert, false))
}
