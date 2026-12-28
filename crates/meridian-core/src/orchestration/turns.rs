use super::agent;
use super::decision::{CommandDecision, CommandRejection};
use super::events::{DomainEvent, DomainEventKind, EffectIntent, SteerOutcome, TerminalRunStatus};
use super::queue::{cancel_queued_run, pause_pending_queue, settle_followup};
use super::requests::cancel_open_requests;
use super::threads::schedule_title_generation;
use crate::domain::{
    MessageStatus, Run, RunStatus, ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
};
use crate::git::GitAction;
use crate::ids::{RunId, ThreadId};
use crate::title::completed_user_turns;
use chrono::{DateTime, Utc};
use serde_json::Value;

pub(super) const STEERED_INTO: &str = "steered_into";

pub(super) fn find_run<'a>(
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

pub(super) fn user_item<'a>(state: &'a ThreadState, run_id: &RunId) -> Option<&'a TurnItem> {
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
        ..CommandDecision::default()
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
                .insert(STEERED_INTO.to_owned(), Value::String(target.to_string()));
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

pub(super) fn interrupt_run(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    reason: Option<&str>,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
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
        run.metadata.insert(
            "interrupt_reason".to_owned(),
            Value::String(reason.to_owned()),
        );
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
        ..CommandDecision::default()
    };
    cancel_open_requests(state, run_id, now, &mut decision);
    pause_pending_queue(state, run_id, now, &mut decision);
    Ok(decision)
}

pub(super) fn prepare_turn(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let mut run = find_run(state, thread_id, run_id)?.clone();
    if run.status != RunStatus::Queued {
        return Err(CommandRejection::RunNotQueued);
    }
    if state.active_run().is_none_or(|first| first.id != *run_id) {
        return Err(CommandRejection::RunNotFirst);
    }
    if state.git_operations.iter().any(|operation| {
        matches!(operation.action, GitAction::Commit { .. }) && !operation.status.is_terminal()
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
        ..CommandDecision::default()
    })
}

pub(super) fn start_steer(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    target_run_id: &RunId,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let mut run = find_run(state, thread_id, run_id)?.clone();
    if run.status != RunStatus::Queued {
        return Err(CommandRejection::RunNotQueued);
    }
    if state
        .active_run()
        .is_none_or(|active| active.id != *target_run_id || active.status != RunStatus::Running)
    {
        return Err(CommandRejection::RunNotSteerable);
    }
    run.status = RunStatus::Steering;
    Ok(run_decision(run, now))
}

pub(super) fn finish_steer(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    target_run_id: &RunId,
    outcome: &SteerOutcome,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let run = find_run(state, thread_id, run_id)?;
    if run.status != RunStatus::Steering {
        return Err(CommandRejection::RunNotSteerable);
    }
    settle_steer(state, run, target_run_id, outcome, now)
}

pub(super) fn start_turn(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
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
        ..CommandDecision::default()
    };
    if let Some(revision) = title_revision {
        schedule_title_generation(state, thread_id, run_id, revision, now, &mut decision);
    }
    agent::record_turn(state, now, &mut decision);
    Ok(decision)
}

pub(super) fn finish_turn(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    status: TerminalRunStatus,
    error: Option<&str>,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let mut run = find_run(state, thread_id, run_id)?.clone();
    if run.status.is_terminal() {
        return Err(CommandRejection::RunAlreadyTerminal);
    }
    let pause_queue =
        status != TerminalRunStatus::Completed || run.status == RunStatus::Interrupting;
    run.status = status.into();
    run.completed_at = Some(now);
    run.error = error.map(str::to_owned);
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
        ..CommandDecision::default()
    };
    if status == TerminalRunStatus::Completed && user_triggered {
        let revision = completed_user_turns(state, run_id);
        schedule_title_generation(state, thread_id, run_id, revision, now, &mut decision);
    }
    cancel_open_requests(state, run_id, now, &mut decision);
    if pause_queue {
        pause_pending_queue(state, run_id, now, &mut decision);
    }

    for message in state.messages.iter().filter(|message| {
        message.run_id.as_ref() == Some(run_id) && message.status == MessageStatus::Streaming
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
            _ if item.is_sub_agent_message() => TurnItemStatus::Cancelled,
            TerminalRunStatus::Completed => TurnItemStatus::Completed,
            TerminalRunStatus::Failed => TurnItemStatus::Failed,
            TerminalRunStatus::Cancelled | TerminalRunStatus::Interrupted => {
                TurnItemStatus::Cancelled
            }
        };
        item.release_sub_agent();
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
