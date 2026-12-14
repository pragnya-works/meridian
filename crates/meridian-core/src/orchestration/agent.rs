//! A thread's two agents: the one selected for the next turn and the one that
//! ran the latest.

use super::{
    CommandDecision, CommandRejection, DomainEvent, DomainEventKind, EffectIntent, existing_thread,
    find_run,
};
use crate::domain::{AgentSession, ModelSelection, RunStatus, Thread, ThreadState};
use crate::ids::ThreadId;
use chrono::{DateTime, Utc};

/// Selects what the next turn runs on. Choosing another provider closes the
/// old session, and does not yet change who ran the conversation.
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
        // Threads saved before the running agent was recorded: the selection
        // being replaced is the best account of who ran them.
        if thread.last_provider_instance_id.is_none()
            && state.runs.iter().any(|run| run.started_at.is_some())
        {
            thread.last_provider_instance_id = Some(previous.clone());
        }
        // The next provider starts its own session.
        thread.context_usage = None;
        close = Some(EffectIntent::CloseProviderSession {
            thread_id: thread.id.clone(),
            provider_instance_id: previous,
        });
    }
    thread.model_selection = selection.clone();
    Ok(close)
}

/// The selected provider took a turn, so the conversation is now its agent's.
pub(super) fn record_turn(state: &ThreadState, now: DateTime<Utc>, decision: &mut CommandDecision) {
    let Some(current) = &state.thread else {
        return;
    };
    let agent = &current.model_selection.provider_instance_id;
    if current.last_provider_instance_id.as_ref() == Some(agent) {
        return;
    }
    // A snapshot already in this decision would overwrite one added after it.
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
    // Not activity: `updated_at` stays, so the thread keeps its place in
    // recency-ordered lists.
    let mut thread = current.clone();
    thread.last_provider_instance_id = Some(agent.clone());
    decision.events.push(DomainEvent::new(
        thread.id.clone(),
        None,
        now,
        DomainEventKind::ThreadUpdated { thread },
    ));
}

/// Remembers the session that holds the conversation. Like context usage it
/// is not activity, so the thread keeps its place in recency-ordered lists.
pub(super) fn bind_session(
    state: &ThreadState,
    thread_id: &ThreadId,
    session: &AgentSession,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    find_run(state, thread_id, &session.run_id)?;
    let current = existing_thread(state, thread_id)?;
    if current.model_selection.provider_instance_id != session.provider_instance_id
        || current.agent_session.as_ref() == Some(session)
    {
        return Ok(CommandDecision::default());
    }
    let mut thread = current.clone();
    thread.agent_session = Some(session.clone());
    Ok(CommandDecision {
        events: vec![DomainEvent::new(
            thread_id.clone(),
            None,
            now,
            DomainEventKind::ThreadUpdated { thread },
        )],
        effects: vec![],
    })
}
