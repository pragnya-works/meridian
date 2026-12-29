use super::decision::{CommandDecision, CommandRejection};
use super::events::{DomainEvent, DomainEventKind, EffectIntent};
use super::{existing_thread, reverts};
use crate::domain::{RewindPhase, Run, Thread, ThreadRewind, ThreadState};
use crate::git::GitAction;
use crate::ids::{CheckpointId, CommandId, RunId, ThreadId};
use crate::title::completed_turns;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindFiles {
    pub checkpoint_id: CheckpointId,
    pub plan: String,
}

pub(super) struct Turn<'a> {
    pub state: &'a ThreadState,
    pub thread_id: &'a ThreadId,
    pub now: DateTime<Utc>,
}

impl<'a> Turn<'a> {
    fn idle_thread(&self) -> Result<&'a Thread, CommandRejection> {
        let thread = existing_thread(self.state, self.thread_id)?;
        if thread.archived_at.is_some() {
            return Err(CommandRejection::ThreadArchived);
        }
        if self.state.active_run().is_some() {
            return Err(CommandRejection::AgentWorking);
        }
        if self.state.is_rewinding() {
            return Err(CommandRejection::RewindInFlight);
        }
        if self.state.is_reverting() {
            return Err(CommandRejection::RevertInFlight);
        }
        if self.state.git_operations.iter().any(|operation| {
            matches!(operation.action, GitAction::Commit { .. }) && !operation.status.is_terminal()
        }) {
            return Err(CommandRejection::GitOperationInFlight);
        }
        Ok(thread)
    }

    fn revert_of(&self, checkpoint_id: &'a CheckpointId) -> reverts::Target<'a> {
        reverts::Target {
            state: self.state,
            thread_id: self.thread_id,
            checkpoint_id,
            now: self.now,
        }
    }

    fn thread_updated(&self, thread: Thread) -> DomainEvent {
        let mut thread = thread;
        thread.updated_at = self.now;
        let updated = DomainEventKind::ThreadUpdated { thread };
        DomainEvent::new(self.thread_id.clone(), None, self.now, updated)
    }

    fn run_updated(&self, run: Run) -> DomainEvent {
        let id = run.id.clone();
        let updated = DomainEventKind::RunUpdated { run };
        DomainEvent::new(self.thread_id.clone(), Some(id), self.now, updated)
    }

    fn hide(&self, thread: &Thread, rewind: ThreadRewind, decision: &mut CommandDecision) {
        let Some(start) = self.state.rewind_start(&rewind.run_id) else {
            return;
        };
        let tag = Value::String(rewind.id.as_str().to_owned());
        let mut hidden = std::collections::HashSet::new();
        for run in self.state.runs_from(start) {
            hidden.insert(run.id.as_str());
            let mut run = run.clone();
            run.metadata.insert(Run::REWOUND.to_owned(), tag.clone());
            decision.events.push(self.run_updated(run));
        }
        let kept = completed_turns(
            self.state
                .runs
                .iter()
                .filter(|run| !hidden.contains(&run.id.as_str())),
        );
        let title_before = thread.title_state.clone();
        let mut thread = forget_agent(thread);
        let titles = &mut thread.title_state;
        titles.scheduled_revision = titles.scheduled_revision.min(kept);
        titles.generated_revision = titles.generated_revision.min(kept);
        decision.effects.push(EffectIntent::CloseProviderSession {
            thread_id: self.thread_id.clone(),
            provider_instance_id: thread.agent_instance_id().to_owned(),
        });
        thread.rewind = Some(ThreadRewind {
            phase: RewindPhase::Rewound,
            title_before: Some(title_before),
            replaces: None,
            ..rewind
        });
        decision.events.push(self.thread_updated(thread));
    }

    fn reveal(&self, thread: &Thread, id: &CommandId, decision: &mut CommandDecision) {
        let tagged = |run: &&Run| run.rewound_by() == Some(id.as_str());
        for run in self.state.rewound.runs.iter().filter(tagged) {
            let mut run = run.clone();
            run.metadata.remove(Run::REWOUND);
            decision.events.push(self.run_updated(run));
        }
        let mut thread = forget_agent(thread);
        if let Some(previous) = thread
            .rewind
            .as_ref()
            .and_then(|rewind| rewind.title_before.as_ref())
        {
            thread.title_state.scheduled_revision = previous.scheduled_revision;
            thread.title_state.generated_revision = previous.generated_revision;
        }
        thread.rewind = None;
        decision.events.push(self.thread_updated(thread));
    }
}

fn forget_agent(thread: &Thread) -> Thread {
    Thread {
        agent_session: None,
        context_usage: None,
        queue_paused: false,
        ..thread.clone()
    }
}

pub(super) fn rewind(
    turn: Turn<'_>,
    command_id: &CommandId,
    run_id: &RunId,
    files: Option<&RewindFiles>,
) -> Result<CommandDecision, CommandRejection> {
    let thread = turn.idle_thread()?;
    let start = turn
        .state
        .rewind_start(run_id)
        .ok_or(CommandRejection::RunMissing)?;
    let rewind = ThreadRewind {
        id: command_id.clone(),
        run_id: start.id.clone(),
        phase: RewindPhase::Rewound,
        files: None,
        title_before: None,
        replaces: None,
    };
    let Some(files) = files else {
        let mut decision = CommandDecision::default();
        turn.hide(thread, rewind, &mut decision);
        return Ok(decision);
    };
    let checkpoint = turn
        .state
        .rewind_files_start(&start.id)
        .filter(|checkpoint| checkpoint.id == files.checkpoint_id)
        .ok_or(CommandRejection::NothingToRevert)?;
    let mut decision = reverts::request(turn.revert_of(&checkpoint.id), &files.plan)?;
    decision.effects.push(EffectIntent::CloseProviderSession {
        thread_id: turn.thread_id.clone(),
        provider_instance_id: thread.agent_instance_id().to_owned(),
    });
    let mut waiting = thread.clone();
    waiting.rewind = Some(ThreadRewind {
        phase: RewindPhase::RevertingFiles,
        files: Some(checkpoint.id.clone()),
        replaces: thread.rewind.clone().map(Box::new),
        ..rewind
    });
    decision.events.push(turn.thread_updated(waiting));
    Ok(decision)
}

pub(super) fn undo(
    turn: Turn<'_>,
    rewind_id: &CommandId,
) -> Result<CommandDecision, CommandRejection> {
    let thread = turn.idle_thread()?;
    let rewind = thread
        .rewind
        .as_ref()
        .filter(|rewind| rewind.id == *rewind_id)
        .ok_or(CommandRejection::NothingToUndoRewind)?;
    let Some(checkpoint_id) = &rewind.files else {
        let mut decision = CommandDecision::default();
        turn.reveal(thread, &rewind.id, &mut decision);
        return Ok(decision);
    };
    let mut decision = reverts::undo_rewind(turn.revert_of(checkpoint_id))?;
    let mut waiting = thread.clone();
    waiting.rewind = Some(ThreadRewind {
        phase: RewindPhase::RestoringFiles,
        ..rewind.clone()
    });
    decision.events.push(turn.thread_updated(waiting));
    Ok(decision)
}

pub(super) fn files_settled(
    turn: Turn<'_>,
    checkpoint_id: &CheckpointId,
    done: bool,
    decision: &mut CommandDecision,
) {
    let Ok(thread) = existing_thread(turn.state, turn.thread_id) else {
        return;
    };
    let Some(rewind) = thread
        .rewind
        .as_ref()
        .filter(|rewind| rewind.files.as_ref() == Some(checkpoint_id))
    else {
        return;
    };
    match (rewind.phase, done) {
        (RewindPhase::RevertingFiles, true) => turn.hide(thread, rewind.clone(), decision),
        (RewindPhase::RevertingFiles, false) => {
            let mut thread = thread.clone();
            thread.rewind = rewind.replaces.as_deref().cloned();
            decision.events.push(turn.thread_updated(thread));
        }
        (RewindPhase::RestoringFiles, true) => turn.reveal(thread, &rewind.id, decision),
        (RewindPhase::RestoringFiles, false) => {
            let mut thread = thread.clone();
            thread.rewind = Some(ThreadRewind {
                phase: RewindPhase::Rewound,
                ..rewind.clone()
            });
            decision.events.push(turn.thread_updated(thread));
        }
        (RewindPhase::Rewound, _) => {}
    }
}

pub(super) fn keep(turn: Turn<'_>, decision: &mut CommandDecision) {
    let rewound = turn
        .state
        .thread
        .as_ref()
        .filter(|thread| thread.rewind.is_some());
    if let Some(thread) = rewound {
        let mut thread = thread.clone();
        thread.rewind = None;
        decision.events.push(turn.thread_updated(thread));
    }
}
