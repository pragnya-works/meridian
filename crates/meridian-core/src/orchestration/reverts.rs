use super::decision::{CommandDecision, CommandRejection};
use super::events::{DomainEvent, DomainEventKind, EffectIntent};
use super::{existing_thread, rewind};
use crate::domain::{Checkpoint, RunStatus, ThreadState};
use crate::git::GitAction;
use crate::ids::{CheckpointId, ThreadId};
use crate::revert::{
    FileRevert, KeptFile, KeptReason, RepositorySnapshot, RevertResult, RevertStatus,
};
use chrono::{DateTime, Utc};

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
            .every_checkpoint()
            .find(|checkpoint| checkpoint.id == *self.checkpoint_id)
            .ok_or(CommandRejection::CheckpointMissing)
    }

    fn visible(&self) -> Result<&'a Checkpoint, CommandRejection> {
        existing_thread(self.state, self.thread_id)?;
        self.state
            .checkpoints
            .iter()
            .find(|checkpoint| checkpoint.id == *self.checkpoint_id)
            .ok_or(CommandRejection::CheckpointMissing)
    }

    fn writable(&self) -> Result<&'a Checkpoint, CommandRejection> {
        let checkpoint = self.checkpoint()?;
        let thread = existing_thread(self.state, self.thread_id)?;
        if thread.archived_at.is_some() {
            return Err(CommandRejection::ThreadArchived);
        }
        if self.state.is_inherited(&checkpoint.run_id) {
            return Err(CommandRejection::TurnInherited);
        }
        if self.state.is_reverting() {
            return Err(CommandRejection::RevertInFlight);
        }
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
            ..CommandDecision::default()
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
    let checkpoint = target.visible()?;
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
    if !target.state.can_revert_from(checkpoint) {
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
    target.visible()?;
    undo_revert(target)
}

pub(super) fn undo_rewind(target: Target<'_>) -> Result<CommandDecision, CommandRejection> {
    let checkpoint = target.checkpoint()?;
    if checkpoint.revert.as_ref().map(|revert| revert.status) != Some(RevertStatus::Reverted) {
        return Err(CommandRejection::NothingToUndo);
    }
    undo_revert(target)
}

fn undo_revert(target: Target<'_>) -> Result<CommandDecision, CommandRejection> {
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
    let wanted = if undoing {
        RevertStatus::Undone
    } else {
        RevertStatus::Reverted
    };
    let only_edited = matches!(
        result,
        RevertResult::Finished { files, kept }
            if files.is_empty()
                && !kept.is_empty()
                && kept.iter().all(|file| file.reason == KeptReason::ChangedSince)
    );
    let reached = revert.status == wanted || (undoing && only_edited);
    let mut decision = target.decide(revert, false);
    let turn = rewind::Turn {
        state: target.state,
        thread_id: target.thread_id,
        now: target.now,
    };
    rewind::files_settled(turn, target.checkpoint_id, reached, &mut decision);
    Ok(decision)
}
