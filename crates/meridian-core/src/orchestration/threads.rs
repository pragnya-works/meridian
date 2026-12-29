use super::decision::{CommandDecision, CommandRejection};
use super::events::{DomainEvent, DomainEventKind, EffectIntent};
use super::queue::{push_user_turn, queued_user_turn};
use super::turns::find_run;
use super::{MessageInput, agent, existing_thread};
use crate::domain::{
    ContextUsage, InteractionMode, ModelSelection, RuntimeMode, Thread, ThreadState,
    ThreadTitleOrigin, ThreadTitleState,
};
use crate::ids::{ProjectId, RunId, ThreadId};
use crate::title::{
    clean_generated_title, completed_turns, derived_initial_title, legacy_title_is_automatic,
    title_checkpoint_crossed, title_generation_due,
};
use chrono::{DateTime, Utc};

pub(super) fn schedule_title_generation(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    revision: u32,
    now: DateTime<Utc>,
    decision: &mut CommandDecision,
) {
    let Some(current) = &state.thread else {
        return;
    };
    let legacy_automatic =
        current.title_state.origin == ThreadTitleOrigin::Legacy && legacy_title_is_automatic(state);
    let eligible = current.title_state.origin == ThreadTitleOrigin::Automatic || legacy_automatic;
    let scheduled = current.title_state.scheduled_revision;
    let new_direction = current.forked_from.is_some() && scheduled == inherited_turns(state);
    if eligible
        && (title_checkpoint_crossed(scheduled, revision) || new_direction)
        && current.title_state.generated_revision < revision
    {
        let mut thread = current.clone();
        thread.title_state.origin = ThreadTitleOrigin::Automatic;
        thread.title_state.scheduled_revision = revision;
        thread.updated_at = current.updated_at;
        decision.events.push(DomainEvent::new(
            thread_id.clone(),
            Some(run_id.clone()),
            now,
            DomainEventKind::ThreadUpdated { thread },
        ));
        decision.effects.push(EffectIntent::GenerateThreadTitle {
            thread_id: thread_id.clone(),
            revision,
        });
    }
}

fn inherited_turns(state: &ThreadState) -> u32 {
    let inherited = state.runs.iter().filter(|run| run.is_inherited());
    completed_turns(inherited)
}

pub(super) struct NewThread<'a> {
    pub project_id: &'a ProjectId,
    pub title: &'a str,
    pub model_selection: &'a ModelSelection,
    pub runtime_mode: &'a RuntimeMode,
    pub interaction_mode: &'a InteractionMode,
    pub branch: Option<&'a str>,
    pub worktree_path: Option<&'a str>,
    pub worktree_isolation: bool,
    pub initial_message: Option<&'a MessageInput>,
}

pub(super) fn create_thread(
    state: &ThreadState,
    thread_id: &ThreadId,
    new: NewThread<'_>,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    if state.thread.is_some() {
        return Err(CommandRejection::ThreadAlreadyExists);
    }

    let title_origin = new
        .initial_message
        .map(|input| {
            let derived = derived_initial_title(
                &input.text,
                input.attachments.first().map(|file| file.name.as_str()),
            );
            if new.title == derived {
                ThreadTitleOrigin::Automatic
            } else {
                ThreadTitleOrigin::Manual
            }
        })
        .unwrap_or(ThreadTitleOrigin::Manual);
    let thread = Thread {
        id: thread_id.clone(),
        project_id: new.project_id.clone(),
        title: new.title.to_owned(),
        title_state: ThreadTitleState {
            origin: title_origin,
            scheduled_revision: 0,
            generated_revision: 0,
        },
        model_selection: new.model_selection.clone(),
        runtime_mode: new.runtime_mode.clone(),
        interaction_mode: new.interaction_mode.clone(),
        branch: new.branch.map(str::to_owned),
        worktree_path: new.worktree_path.map(str::to_owned),
        worktree_isolation: new.worktree_isolation || new.worktree_path.is_some(),
        queue_paused: false,
        created_at: now,
        updated_at: now,
        archived_at: None,
        settled_at: None,
        context_usage: None,
        last_provider_instance_id: None,
        agent_session: None,
        forked_from: None,
        rewind: None,
    };
    let mut decision = CommandDecision::default();
    decision.events.push(DomainEvent::new(
        thread_id.clone(),
        None,
        now,
        DomainEventKind::ThreadCreated { thread },
    ));

    if let Some(input) = new.initial_message {
        if input.text.trim().is_empty() && input.attachments.is_empty() {
            return Err(CommandRejection::EmptyMessage);
        }
        let (message, item, run) = queued_user_turn(
            state,
            thread_id.clone(),
            input.message_id.clone(),
            input.text.clone(),
            input.attachments.clone(),
            now,
        );
        push_user_turn(&mut decision, message, item, run, now);
    }
    Ok(decision)
}

pub(super) struct ThreadChange<'a> {
    pub title: Option<&'a str>,
    pub model_selection: Option<&'a ModelSelection>,
    pub runtime_mode: Option<&'a RuntimeMode>,
    pub interaction_mode: Option<&'a InteractionMode>,
    pub worktree_isolation: Option<bool>,
    pub branch: Option<&'a str>,
    pub worktree_path: Option<&'a str>,
}

pub(super) fn update_thread(
    state: &ThreadState,
    thread_id: &ThreadId,
    change: ThreadChange<'_>,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let current = existing_thread(state, thread_id)?;
    let mut thread = current.clone();
    if let Some(title) = change.title {
        let title = title.trim();
        if title.is_empty() {
            return Err(CommandRejection::EmptyTitle);
        }
        let changed = title != current.title;
        title.clone_into(&mut thread.title);
        if changed {
            thread.title_state.origin = ThreadTitleOrigin::Manual;
        }
    }
    let mut effects = vec![];
    if let Some(selection) = change.model_selection {
        effects.extend(agent::select(state, &mut thread, selection)?);
    }
    if let Some(mode) = change.runtime_mode {
        thread.runtime_mode = mode.clone();
    }
    if let Some(mode) = change.interaction_mode {
        thread.interaction_mode = mode.clone();
    }
    if let Some(branch) = change.branch {
        thread.branch = Some(branch.to_owned());
    }
    if let Some(path) = change.worktree_path {
        thread.worktree_path = Some(path.to_owned());
    }
    thread.worktree_isolation = thread.worktree_path.is_some()
        || change
            .worktree_isolation
            .unwrap_or(current.worktree_isolation);
    if thread == *current {
        return Ok(CommandDecision::default());
    }
    thread.updated_at = now;
    Ok(CommandDecision {
        events: vec![DomainEvent::new(
            thread_id.clone(),
            None,
            now,
            DomainEventKind::ThreadUpdated { thread },
        )],
        effects,
        ..CommandDecision::default()
    })
}

pub(super) fn accept_generated_title(
    state: &ThreadState,
    thread_id: &ThreadId,
    revision: u32,
    title: &str,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let current = existing_thread(state, thread_id)?;
    if !title_generation_due(state, revision) {
        return Ok(CommandDecision::default());
    }
    let Some(title) = clean_generated_title(title) else {
        return Ok(CommandDecision::default());
    };
    let mut thread = current.clone();
    thread.title = title;
    thread.title_state.origin = ThreadTitleOrigin::Automatic;
    thread.title_state.generated_revision = thread.title_state.generated_revision.max(revision);
    if thread == *current {
        return Ok(CommandDecision::default());
    }
    thread.updated_at = current.updated_at;
    Ok(CommandDecision {
        events: vec![DomainEvent::new(
            thread_id.clone(),
            None,
            now,
            DomainEventKind::ThreadUpdated { thread },
        )],
        ..CommandDecision::default()
    })
}

pub(super) fn archive_thread(
    state: &ThreadState,
    thread_id: &ThreadId,
    archived: bool,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let current = existing_thread(state, thread_id)?;
    if current.archived_at.is_some() == archived {
        return Ok(CommandDecision::default());
    }
    let mut thread = current.clone();
    let mut effects = vec![];
    if archived {
        if state.active_run().is_some() {
            return Err(CommandRejection::ThreadBusy);
        }
        thread.archived_at = Some(now);
        effects.push(EffectIntent::CloseProviderSession {
            thread_id: thread_id.clone(),
            provider_instance_id: thread.model_selection.provider_instance_id.clone(),
        });
    } else {
        thread.archived_at = None;
    }
    thread.updated_at = now;
    Ok(CommandDecision {
        events: vec![DomainEvent::new(
            thread_id.clone(),
            None,
            now,
            DomainEventKind::ThreadUpdated { thread },
        )],
        effects,
        ..CommandDecision::default()
    })
}

pub(super) fn record_context_usage(
    state: &ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    provider_instance_id: &str,
    usage: ContextUsage,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    find_run(state, thread_id, run_id)?;
    let current = existing_thread(state, thread_id)?;
    if current.model_selection.provider_instance_id != provider_instance_id
        || current.context_usage == Some(usage)
    {
        return Ok(CommandDecision::default());
    }
    let mut thread = current.clone();
    thread.context_usage = Some(usage);
    Ok(CommandDecision {
        events: vec![DomainEvent::new(
            thread_id.clone(),
            None,
            now,
            DomainEventKind::ThreadUpdated { thread },
        )],
        ..CommandDecision::default()
    })
}
