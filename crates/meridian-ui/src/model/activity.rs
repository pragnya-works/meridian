use super::ThreadStatus;
use meridian_core::domain::{ProviderRequestKind, ThreadState};
use meridian_core::ids::{RunId, RuntimeRequestId};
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
