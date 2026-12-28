use chrono::{DateTime, Utc};
use meridian_core::domain::{RunStatus, ThreadState};
use meridian_core::ids::ThreadId;
use meridian_store::{LoadedThread, StoredEvent};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const BUDGET_BYTES: usize = 256 * 1024 * 1024;
const GROWTH_BYTES: usize = 8 * 1024 * 1024;
const QUIET: Duration = Duration::from_secs(10);

pub(super) struct LiveThread {
    state: ThreadState,
    loaded_bytes: usize,
    grown_bytes: usize,
}

impl LiveThread {
    pub(super) fn state(&self) -> &ThreadState {
        &self.state
    }

    pub(super) fn apply(&mut self, committed: &[StoredEvent]) {
        for stored in committed {
            self.state.apply(&stored.event);
            self.grown_bytes += serde_json::to_vec(&stored.event).map_or(0, |json| json.len());
        }
        in_saved_order(&mut self.state);
    }

    fn bytes(&self) -> usize {
        self.loaded_bytes + self.grown_bytes
    }

    fn is_working(&self) -> bool {
        let working = |status: RunStatus| status.is_active() && status != RunStatus::Queued;
        self.state.thread.is_some() && self.state.runs.iter().any(|run| working(run.status))
    }

    fn is_worth_keeping(&self) -> bool {
        self.is_working() && self.grown_bytes <= self.loaded_bytes.max(GROWTH_BYTES)
    }
}

impl From<LoadedThread> for LiveThread {
    fn from(loaded: LoadedThread) -> Self {
        Self {
            state: loaded.state,
            loaded_bytes: loaded.bytes,
            grown_bytes: 0,
        }
    }
}

struct Kept {
    thread: LiveThread,
    used: Instant,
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
        if thread.is_worth_keeping() && self.make_room(thread.bytes(), now) {
            self.kept.insert(thread_id, Kept { thread, used: now });
        }
    }

    fn make_room(&mut self, needed: usize, now: Instant) -> bool {
        let mut held = self
            .kept
            .values()
            .map(|kept| kept.thread.bytes())
            .sum::<usize>();
        let mut quiet = self
            .kept
            .iter()
            .filter(|(_, kept)| now.saturating_duration_since(kept.used) >= QUIET)
            .map(|(thread_id, kept)| (kept.used, thread_id.clone()))
            .collect::<Vec<_>>();
        quiet.sort_by_key(|(used, _)| *used);
        for (_, thread_id) in quiet {
            if held + needed <= self.budget_bytes {
                break;
            }
            if let Some(dropped) = self.take(&thread_id) {
                held -= dropped.bytes();
            }
        }
        held == 0 || held + needed <= self.budget_bytes
    }
}

fn in_saved_order(state: &mut ThreadState) {
    let by_time = |left: (DateTime<Utc>, &str), right: (DateTime<Utc>, &str)| {
        let saved = |(time, id): (DateTime<Utc>, _)| (time.timestamp_micros(), id);
        saved(left).cmp(&saved(right))
    };
    sort(&mut state.messages, |left, right| {
        by_time(
            (left.created_at, left.id.as_str()),
            (right.created_at, right.id.as_str()),
        )
    });
    sort(&mut state.runtime_requests, |left, right| {
        by_time(
            (left.created_at, left.id.as_str()),
            (right.created_at, right.id.as_str()),
        )
    });
    sort(&mut state.git_operations, |left, right| {
        by_time(
            (left.created_at, left.id.as_str()),
            (right.created_at, right.id.as_str()),
        )
    });
    sort(&mut state.runs, |left, right| {
        left.ordinal.cmp(&right.ordinal)
    });
    sort(&mut state.turn_items, |left, right| {
        left.ordinal.cmp(&right.ordinal)
    });
    sort(&mut state.checkpoints, |left, right| {
        left.ordinal.cmp(&right.ordinal)
    });
}

fn sort<T>(items: &mut [T], order: impl Fn(&T, &T) -> Ordering) {
    if !items.is_sorted_by(|left, right| order(left, right).is_le()) {
        items.sort_by(order);
    }
}

#[cfg(test)]
mod tests;
