use super::{AppModel, PendingLoad, ThreadStatus};
use crate::client::ClientCommand;
use meridian_core::domain::{ProviderRequestKind, ThreadState};
use meridian_core::ids::{RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{DomainEvent, DomainEventKind};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Activity {
    active_runs: HashSet<RunId>,
    open_requests: HashMap<RuntimeRequestId, ProviderRequestKind>,
}

impl Activity {
    pub(super) fn from_state(state: &ThreadState) -> Self {
        Self {
            active_runs: state
                .runs
                .iter()
                .filter(|run| run.status.is_active())
                .map(|run| run.id.clone())
                .collect(),
            open_requests: state
                .runtime_requests
                .iter()
                .filter(|request| request.resolved_at.is_none())
                .map(|request| (request.id.clone(), request.kind.clone()))
                .collect(),
        }
    }

    pub(super) fn follows(event: &DomainEvent) -> bool {
        matches!(
            event.kind,
            DomainEventKind::RunUpdated { .. } | DomainEventKind::RuntimeRequestUpdated { .. }
        )
    }

    pub(super) fn observe(&mut self, event: &DomainEvent) {
        match &event.kind {
            DomainEventKind::RunUpdated { run } => {
                if run.status.is_active() {
                    self.active_runs.insert(run.id.clone());
                } else {
                    self.active_runs.remove(&run.id);
                }
            }
            DomainEventKind::RuntimeRequestUpdated { request } => {
                if request.resolved_at.is_none() {
                    self.open_requests
                        .insert(request.id.clone(), request.kind.clone());
                } else {
                    self.open_requests.remove(&request.id);
                }
            }
            _ => {}
        }
    }

    pub(super) fn status(&self) -> ThreadStatus {
        if self
            .open_requests
            .values()
            .any(|kind| *kind == ProviderRequestKind::UserInput)
        {
            ThreadStatus::NeedsInput
        } else if !self.open_requests.is_empty() {
            ThreadStatus::NeedsApproval
        } else if !self.active_runs.is_empty() {
            ThreadStatus::Working
        } else {
            ThreadStatus::Idle
        }
    }
}

impl AppModel {
    pub(super) fn catch_up(&mut self) -> Vec<ClientCommand> {
        self.refreshing.clear();
        let selected = self.selected_thread.as_ref();
        let busy = self
            .activity
            .iter()
            .filter(|(thread_id, activity)| {
                activity.status() != ThreadStatus::Idle && selected != Some(*thread_id)
            })
            .map(|(thread_id, _)| thread_id.clone())
            .collect::<Vec<_>>();
        let mut commands = vec![];
        for thread_id in busy {
            let load_id = self.next_load_id;
            self.next_load_id += 1;
            let pending = PendingLoad {
                thread_id: thread_id.clone(),
                id: load_id,
                events: vec![],
            };
            self.refreshing.insert(thread_id.clone(), pending);
            commands.push(ClientCommand::LoadActivity { thread_id, load_id });
        }
        commands.extend(self.reload_thread());
        commands
    }

    pub(super) fn take_refresh(
        &mut self,
        thread_id: &ThreadId,
        load_id: u64,
    ) -> Option<PendingLoad> {
        if self
            .refreshing
            .get(thread_id)
            .is_none_or(|pending| pending.id != load_id)
        {
            return None;
        }
        self.refreshing.remove(thread_id)
    }

    pub(super) fn finish_activity(
        &mut self,
        thread_id: ThreadId,
        load_id: u64,
        state: &ThreadState,
    ) {
        let Some(pending) = self.take_refresh(&thread_id, load_id) else {
            return;
        };
        let mut activity = Activity::from_state(state);
        for event in pending.events {
            activity.observe(&event);
        }
        self.activity.insert(thread_id, activity);
    }
}
