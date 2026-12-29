use super::decision::{CommandDecision, CommandRejection};
use super::events::{DomainEvent, DomainEventKind, EffectIntent};
use super::existing_thread;
use super::turns::find_run;
use crate::domain::{AgentSession, ModelSelection, RunStatus, Thread, ThreadState};
use crate::ids::ThreadId;
use chrono::{DateTime, Utc};

pub(super) fn select(
    state: &ThreadState,
    thread: &mut Thread,
    selection: &ModelSelection,
) -> Result<Option<EffectIntent>, CommandRejection> {
    let previous = thread.model_selection.provider_instance_id.clone();
    let mut close = None;
    if selection.provider_instance_id != previous {
        if state.runs.iter().any(|run| {
            run.status.is_active() && (!thread.queue_paused || run.status != RunStatus::Queued)
        }) {
            return Err(CommandRejection::ThreadBusy);
        }
        if thread.last_provider_instance_id.is_none()
            && state.runs.iter().any(|run| run.started_at.is_some())
        {
            thread.last_provider_instance_id = Some(previous.clone());
        }
        thread.context_usage = None;
        close = Some(EffectIntent::CloseProviderSession {
            thread_id: thread.id.clone(),
            provider_instance_id: previous,
        });
    }
    thread.model_selection = selection.clone();
    Ok(close)
}

pub(super) fn record_turn(state: &ThreadState, now: DateTime<Utc>, decision: &mut CommandDecision) {
    let Some(current) = &state.thread else {
        return;
    };
    let agent = &current.model_selection.provider_instance_id;
    if current.last_provider_instance_id.as_ref() == Some(agent) {
        return;
    }
    let pending = decision
        .events
        .iter_mut()
        .find_map(|event| match &mut event.kind {
            DomainEventKind::ThreadUpdated { thread } => Some(thread),
            _ => None,
        });
    if let Some(thread) = pending {
        thread.last_provider_instance_id = Some(agent.clone());
        return;
    }
    let mut thread = current.clone();
    thread.last_provider_instance_id = Some(agent.clone());
    decision.events.push(DomainEvent::new(
        thread.id.clone(),
        None,
        now,
        DomainEventKind::ThreadUpdated { thread },
    ));
}

pub(super) fn bind_session(
    state: &ThreadState,
    thread_id: &ThreadId,
    session: &AgentSession,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let run = find_run(state, thread_id, &session.run_id)?;
    let current = existing_thread(state, thread_id)?;
    if current.model_selection.provider_instance_id != session.provider_instance_id
        || current.agent_session.as_ref() == Some(session)
    {
        return Ok(CommandDecision::default());
    }
    let mut thread = current.clone();
    thread.agent_session = Some(session.clone());
    let mut events = vec![DomainEvent::new(
        thread_id.clone(),
        None,
        now,
        DomainEventKind::ThreadUpdated { thread },
    )];
    if session.turn_id.is_some() || session.before.is_some() {
        let mut run = run.clone();
        run.metadata.insert(
            crate::domain::Run::SESSION_POSITION.into(),
            serde_json::json!(session),
        );
        events.push(DomainEvent::new(
            thread_id.clone(),
            Some(run.id.clone()),
            now,
            DomainEventKind::RunUpdated { run },
        ));
    }
    Ok(CommandDecision {
        events,
        ..CommandDecision::default()
    })
}
