use super::decision::{CommandDecision, CommandRejection};
use super::events::{DomainEvent, DomainEventKind, EffectIntent};
use super::existing_thread;
use super::requests::cancel_open_requests;
use super::turns::{find_run, user_item};
use crate::domain::{
    Message, MessageRole, MessageStatus, Run, RunStatus, ThreadState, TurnItem, TurnItemKind,
    TurnItemStatus,
};
use crate::ids::{MessageId, RunId, ThreadId, TurnItemId};
use chrono::{DateTime, Utc};

pub(super) fn edit_queued_run(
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
        ..CommandDecision::default()
    })
}

pub(super) fn cancel_queued_run(
    state: &ThreadState,
    run: &Run,
    now: DateTime<Utc>,
) -> CommandDecision {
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

pub(super) fn pause_pending_queue(
    state: &ThreadState,
    run_id: &RunId,
    now: DateTime<Utc>,
    decision: &mut CommandDecision,
) {
    if has_pending_followups(state, run_id) {
        decision.events.extend(queue_state_event(state, true, now));
    }
}

pub(super) fn queue_state_event(
    state: &ThreadState,
    paused: bool,
    now: DateTime<Utc>,
) -> Option<DomainEvent> {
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

pub(super) fn settle_followup(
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
        if let Some(message_id) = &run.trigger_message_id {
            item.payload
                .get_or_insert_with(|| serde_json::json!({"message_id":message_id}));
        }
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
        ..CommandDecision::default()
    }
}

pub(super) fn queued_user_turn(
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
    let mut run = Run {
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
    if state
        .thread
        .as_ref()
        .is_some_and(|thread| thread.rewind.is_some())
    {
        run.metadata
            .insert(Run::AFTER_REWIND.into(), serde_json::Value::Bool(true));
    }
    (message, item, run)
}

pub(super) fn push_user_turn(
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

pub(super) fn cancel_waiting_run(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let run = find_run(state, thread_id, run_id)?;
    if run.status == RunStatus::Cancelled {
        return Ok(CommandDecision::default());
    }
    if run.status != RunStatus::Queued {
        return Err(CommandRejection::RunNotQueued);
    }
    Ok(cancel_queued_run(state, run, now))
}

pub(super) fn steer_queued_run(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    target_run_id: &RunId,
) -> Result<CommandDecision, CommandRejection> {
    let run = find_run(state, thread_id, run_id)?;
    if run.status == RunStatus::Steering {
        return Ok(CommandDecision::default());
    }
    if run.status != RunStatus::Queued {
        return Err(CommandRejection::RunNotQueued);
    }
    if state
        .active_run()
        .is_none_or(|active| active.id != *target_run_id || active.status != RunStatus::Running)
    {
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
        ..CommandDecision::default()
    })
}
