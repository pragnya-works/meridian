mod footprint;
#[cfg(test)]
mod tests;

use footprint::footprint;
use meridian_core::domain::{RunStatus, ThreadState};
use meridian_core::ids::ThreadId;
use meridian_core::orchestration::{DomainEventKind, Record, find};
use meridian_store::StoredEvent;
use serde::Serialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const BUDGET_BYTES: usize = 256 * 1024 * 1024;
const QUIET: Duration = Duration::from_secs(10);

pub(super) struct LiveThread {
    state: ThreadState,
    bytes: usize,
}

impl LiveThread {
    pub(super) fn state(&self) -> &ThreadState {
        &self.state
    }

    pub(super) fn apply(&mut self, committed: &[StoredEvent]) {
        for stored in committed {
            let kind = &stored.event.kind;
            self.bytes -= self.held_for(kind);
            self.state.apply(&stored.event);
            self.bytes += self.held_for(kind);
        }
    }

    fn held_for(&self, kind: &DomainEventKind) -> usize {
        fn held<T: Record + Serialize>(records: &[T], changed: &T) -> usize {
            find(records, changed.id()).map_or(0, footprint)
        }
        let state = &self.state;
        match kind {
            DomainEventKind::ThreadCreated { .. } | DomainEventKind::ThreadUpdated { .. } => {
                state.thread.as_ref().map_or(0, footprint)
            }
            DomainEventKind::MessageUpdated { message } => held(&state.messages, message),
            DomainEventKind::RunUpdated { run } => held(&state.runs, run),
            DomainEventKind::TurnItemUpdated { item } => held(&state.turn_items, item),
            DomainEventKind::RuntimeRequestUpdated { request } => {
                held(&state.runtime_requests, request)
            }
            DomainEventKind::CheckpointUpdated { checkpoint } => {
                held(&state.checkpoints, checkpoint)
            }
            DomainEventKind::GitOperationUpdated { operation } => {
                held(&state.git_operations, operation)
            }
            DomainEventKind::ThreadDeleted => whole(state),
        }
    }

    fn is_working(&self) -> bool {
        let working = |status: RunStatus| status.is_active() && status != RunStatus::Queued;
        self.state.thread.is_some() && self.state.runs.iter().any(|run| working(run.status))
    }
}

impl From<ThreadState> for LiveThread {
    fn from(state: ThreadState) -> Self {
        let bytes = whole(&state);
        Self { state, bytes }
    }
}

fn whole(state: &ThreadState) -> usize {
    fn all<T: Serialize>(records: &[T]) -> usize {
        records.iter().map(footprint).sum()
    }
    state.thread.as_ref().map_or(0, footprint)
        + all(&state.messages)
        + all(&state.runs)
        + all(&state.turn_items)
        + all(&state.runtime_requests)
        + all(&state.checkpoints)
        + all(&state.git_operations)
}

struct Kept {
    thread: LiveThread,
    used: Instant,
}

impl Kept {
    fn is_quiet(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.used) >= QUIET
    }
}

pub(super) struct LiveThreads {
    kept: HashMap<ThreadId, Kept>,
    budget_bytes: usize,
}

impl Default for LiveThreads {
    fn default() -> Self {
        Self {
            kept: HashMap::new(),
            budget_bytes: BUDGET_BYTES,
        }
    }
}

impl LiveThreads {
    pub(super) fn take(&mut self, thread_id: &ThreadId) -> Option<LiveThread> {
        self.kept.remove(thread_id).map(|kept| kept.thread)
    }

    pub(super) fn keep(&mut self, thread_id: ThreadId, thread: LiveThread, now: Instant) {
        if thread.is_working()
            && let Some(in_the_way) = self.in_the_way_of(thread.bytes, now)
        {
            for other in in_the_way {
                self.kept.remove(&other);
            }
            self.kept.insert(thread_id, Kept { thread, used: now });
        }
    }

    fn in_the_way_of(&self, bytes: usize, now: Instant) -> Option<Vec<ThreadId>> {
        let mut held = self
            .kept
            .values()
            .map(|kept| kept.thread.bytes)
            .sum::<usize>();
        let (mut quiet, mut busy): (Vec<_>, Vec<_>) =
            self.kept.iter().partition(|(_, kept)| kept.is_quiet(now));
        quiet.sort_by_key(|(_, kept)| kept.used);
        busy.sort_by_key(|(_, kept)| kept.thread.bytes);
        let mut saved_reading = bytes;
        let mut in_the_way = Vec::new();
        for (thread_id, kept) in quiet.into_iter().chain(busy) {
            if held + bytes <= self.budget_bytes {
                break;
            }
            if !kept.is_quiet(now) {
                saved_reading = saved_reading
                    .checked_sub(kept.thread.bytes)
                    .filter(|left| *left > 0)?;
            }
            held -= kept.thread.bytes;
            in_the_way.push(thread_id.clone());
        }
        Some(in_the_way)
    }
}
