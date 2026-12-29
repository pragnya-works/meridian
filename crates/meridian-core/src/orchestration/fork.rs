use super::decision::{CommandDecision, CommandRejection, Inherited, InheritedMessage};
use super::events::{DomainEvent, DomainEventKind, EffectIntent};
use super::existing_thread;
use super::turns::find_run;
use crate::domain::{
    Checkpoint, ForkOrigin, Message, MessageStatus, Run, RunStatus, RuntimeRequest, Thread,
    ThreadState, ThreadTitleOrigin, ThreadTitleState, TurnItem, TurnItemStatus,
};
use crate::ids::{CheckpointId, MessageId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use crate::title::{completed_turns, legacy_title_is_automatic};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "at", rename_all = "kebab-case")]
pub enum ForkPoint {
    After { run_id: RunId },
    Before { run_id: RunId },
}

pub(super) fn fork_thread(
    state: &ThreadState,
    thread_id: &ThreadId,
    fork_id: &ThreadId,
    point: &ForkPoint,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let source = existing_thread(state, thread_id)?;
    if fork_id == thread_id {
        return Err(CommandRejection::ThreadAlreadyExists);
    }
    if state.is_reverting() {
        return Err(CommandRejection::RevertInFlight);
    }
    let runs = history(state, thread_id, point)?;
    let copy = Copy::new(state, fork_id, &runs);
    let origin = ForkOrigin {
        thread_id: thread_id.clone(),
        run_id: runs
            .iter()
            .rfind(|run| run.steered_into().is_none())
            .map(|run| run.id.clone()),
        title: source.title.clone(),
        own_worktree: source.worktree_isolation,
    };
    let runs = copy.runs();
    let thread = forked(state, source, fork_id, origin, completed_turns(&runs), now);
    let pin = source
        .worktree_isolation
        .then(|| EffectIntent::PinForkFiles {
            thread_id: thread_id.clone(),
            fork_id: fork_id.clone(),
            project_id: source.project_id.clone(),
            folder: source.worktree_path.clone(),
            in_project: source.worktree_path.is_none() && state.own_started_runs().next().is_some(),
        });
    let created = DomainEventKind::ThreadCreated { thread };
    Ok(CommandDecision {
        events: vec![DomainEvent::new(fork_id.clone(), None, now, created)],
        effects: pin.into_iter().collect(),
        inherited: Inherited {
            messages: copy.messages(),
            turn_items: copy.items(),
            runtime_requests: copy.requests(),
            checkpoints: copy.checkpoints(),
            runs,
        },
    })
}

fn history<'a>(
    state: &'a ThreadState,
    thread_id: &ThreadId,
    point: &ForkPoint,
) -> Result<Vec<&'a Run>, CommandRejection> {
    let (ForkPoint::After { run_id } | ForkPoint::Before { run_id }) = point;
    let run = find_run(state, thread_id, run_id)?;
    if run.steered_into().is_some() {
        return Err(CommandRejection::MessageSteered);
    }
    let end = match point {
        ForkPoint::After { .. } => {
            if !run.status.is_terminal() || never_sent(run) {
                return Err(CommandRejection::TurnUnfinished);
            }
            run.ordinal
        }
        ForkPoint::Before { .. } => run.ordinal.saturating_sub(1),
    };
    let reached = |run: &&Run| run.ordinal <= end;
    let targets = state
        .runs
        .iter()
        .filter(reached)
        .map(|run| run.id.as_str())
        .collect::<HashSet<_>>();
    let mut runs = state
        .runs
        .iter()
        .filter(|run| match run.steered_into() {
            Some(target) => targets.contains(target),
            None => reached(run),
        })
        .filter(|run| !never_sent(run))
        .collect::<Vec<_>>();
    if runs.iter().any(|run| !run.status.is_terminal()) {
        return Err(CommandRejection::TurnUnfinished);
    }
    runs.sort_by_key(|run| run.ordinal);
    Ok(runs)
}

impl ThreadState {
    pub fn last_finished_turn(&self) -> Option<&Run> {
        let sent = self
            .runs
            .iter()
            .filter(|run| run.status.is_terminal() && !never_sent(run))
            .filter(|run| run.steered_into().is_none());
        sent.max_by_key(|run| run.ordinal)
    }
}

fn never_sent(run: &Run) -> bool {
    run.status == RunStatus::Cancelled && run.started_at.is_none()
}

fn forked(
    state: &ThreadState,
    source: &Thread,
    fork_id: &ThreadId,
    origin: ForkOrigin,
    titled: u32,
    now: DateTime<Utc>,
) -> Thread {
    let automatic = match source.title_state.origin {
        ThreadTitleOrigin::Automatic => true,
        ThreadTitleOrigin::Manual => false,
        ThreadTitleOrigin::Legacy => legacy_title_is_automatic(state),
    };
    Thread {
        id: fork_id.clone(),
        title_state: ThreadTitleState {
            origin: if automatic {
                ThreadTitleOrigin::Automatic
            } else {
                ThreadTitleOrigin::Manual
            },
            scheduled_revision: titled,
            generated_revision: titled,
        },
        branch: None,
        worktree_path: None,
        queue_paused: false,
        created_at: now,
        updated_at: now,
        archived_at: None,
        settled_at: None,
        context_usage: None,
        agent_session: None,
        forked_from: Some(origin),
        rewind: None,
        ..source.clone()
    }
}

struct Copy<'a> {
    state: &'a ThreadState,
    fork_id: &'a ThreadId,
    kept: &'a [&'a Run],
    runs: HashMap<&'a RunId, RunId>,
    messages: HashMap<&'a MessageId, MessageId>,
    kept_items: Vec<&'a TurnItem>,
    items: HashMap<&'a TurnItemId, TurnItemId>,
}

impl<'a> Copy<'a> {
    fn new(state: &'a ThreadState, fork_id: &'a ThreadId, kept: &'a [&'a Run]) -> Self {
        let runs = kept
            .iter()
            .map(|run| (&run.id, RunId::new()))
            .collect::<HashMap<_, _>>();
        let of_kept = |run: Option<&RunId>| run.is_some_and(|run| runs.contains_key(run));
        let messages = state
            .messages
            .iter()
            .filter(|message| of_kept(message.run_id.as_ref()))
            .map(|message| (&message.id, MessageId::new()))
            .collect();
        let mut sorted = state.turn_items.iter().collect::<Vec<_>>();
        sorted.sort_by_key(|item| item.ordinal);
        let last = sorted
            .iter()
            .rposition(|item| of_kept(item.run_id.as_ref()))
            .map_or(0, |last| last + 1);
        let mut items = HashMap::new();
        let mut kept_items = Vec::new();
        for item in &sorted[..last] {
            let reached = of_kept(item.run_id.as_ref());
            let placed = item
                .parent_item_id
                .as_ref()
                .is_none_or(|parent| items.contains_key(parent));
            if reached && placed {
                items.insert(&item.id, TurnItemId::new());
                kept_items.push(*item);
            }
        }
        Self {
            state,
            fork_id,
            kept,
            runs,
            messages,
            kept_items,
            items,
        }
    }

    fn run(&self, id: Option<&RunId>) -> Option<RunId> {
        self.runs.get(id?).cloned()
    }

    fn runs(&self) -> Vec<Run> {
        self.kept
            .iter()
            .zip(1..)
            .map(|(run, ordinal)| {
                let mut metadata = run.metadata.clone();
                metadata.remove(Run::SESSION_POSITION);
                metadata.remove(Run::AFTER_REWIND);
                metadata.insert(Run::INHERITED.to_owned(), Value::Bool(true));
                if let Some(target) = metadata.get_mut(Run::STEERED_INTO)
                    && let Some(copied) = run
                        .steered_into()
                        .and_then(|target| RunId::parse(target).ok())
                        .and_then(|target| self.run(Some(&target)))
                {
                    *target = Value::String(copied.to_string());
                }
                Run {
                    id: self.runs[&run.id].clone(),
                    thread_id: self.fork_id.clone(),
                    ordinal,
                    trigger_message_id: run
                        .trigger_message_id
                        .as_ref()
                        .and_then(|id| self.messages.get(id).cloned()),
                    root_node_id: None,
                    metadata,
                    ..(*run).clone()
                }
            })
            .collect()
    }

    fn messages(&self) -> Vec<InheritedMessage> {
        self.state
            .messages
            .iter()
            .filter_map(|message| {
                let copied = Message {
                    id: self.messages.get(&message.id)?.clone(),
                    thread_id: self.fork_id.clone(),
                    run_id: self.run(message.run_id.as_ref()),
                    status: match message.status {
                        MessageStatus::Streaming => MessageStatus::Cancelled,
                        ref settled => settled.clone(),
                    },
                    ..message.clone()
                };
                Some(InheritedMessage {
                    from: message.id.clone(),
                    message: copied,
                })
            })
            .collect()
    }

    fn items(&self) -> Vec<TurnItem> {
        self.kept_items
            .iter()
            .zip(1..)
            .map(|(item, ordinal)| {
                let mut copied = TurnItem {
                    id: self.items[&item.id].clone(),
                    thread_id: self.fork_id.clone(),
                    run_id: self.run(item.run_id.as_ref()),
                    parent_item_id: item
                        .parent_item_id
                        .as_ref()
                        .and_then(|parent| self.items.get(parent).cloned()),
                    ordinal,
                    status: if item.status.is_open() {
                        TurnItemStatus::Cancelled
                    } else {
                        item.status.clone()
                    },
                    ..(*item).clone()
                };
                copied.release_sub_agent();
                if let Some(Value::Object(fields)) = &mut copied.payload
                    && let Some(message) = fields.get_mut("message_id")
                    && let Some(id) = message
                        .as_str()
                        .and_then(|id| MessageId::parse(id).ok())
                        .and_then(|id| self.messages.get(&id))
                {
                    *message = Value::String(id.to_string());
                }
                copied
            })
            .collect()
    }

    fn requests(&self) -> Vec<RuntimeRequest> {
        self.state
            .runtime_requests
            .iter()
            .filter(|request| request.resolved_at.is_some())
            .filter_map(|request| {
                let parent_item_id = match &request.parent_item_id {
                    Some(parent) => Some(self.items.get(parent)?.clone()),
                    None => None,
                };
                Some(RuntimeRequest {
                    id: RuntimeRequestId::new(),
                    thread_id: self.fork_id.clone(),
                    run_id: Some(self.run(request.run_id.as_ref())?),
                    parent_item_id,
                    ..request.clone()
                })
            })
            .collect()
    }

    fn checkpoints(&self) -> Vec<Checkpoint> {
        let mut kept = self
            .state
            .checkpoints
            .iter()
            .filter_map(|checkpoint| Some((checkpoint, self.run(Some(&checkpoint.run_id))?)))
            .collect::<Vec<_>>();
        kept.sort_by_key(|(checkpoint, _)| checkpoint.ordinal);
        kept.into_iter()
            .zip(1..)
            .map(|((checkpoint, run_id), ordinal)| {
                let mut copied = Checkpoint {
                    id: CheckpointId::new(),
                    thread_id: self.fork_id.clone(),
                    run_id,
                    ordinal,
                    commit_id: None,
                    parent_commit_id: None,
                    repositories: vec![],
                    ..checkpoint.clone()
                };
                if let Some(revert) = &mut copied.revert {
                    revert.repositories.clear();
                }
                copied
            })
            .collect()
    }
}
