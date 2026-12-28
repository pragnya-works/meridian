use super::Shell;
use crate::client::{ClientCommand, ClientUpdate};
use crate::model::ConnectionState;
use crate::timeline::ForkAction;
use meridian_core::ids::ThreadId;
use meridian_core::orchestration::ForkPoint;
use meridian_server::transport::ThreadForkInput;

pub(super) struct Forking {
    source: ThreadId,
    fork_id: ThreadId,
}

impl Shell {
    pub(super) fn can_fork(&self) -> bool {
        self.model.connection == ConnectionState::Connected && self.view.forking.is_none()
    }

    pub(super) fn act_on_fork(&mut self, action: ForkAction) {
        match action {
            ForkAction::Start(point) => self.start_fork(point),
            ForkAction::Open(thread_id) => self.open_thread(thread_id, None),
        }
    }

    pub(super) fn fork_latest_turn(&mut self) {
        let latest = self
            .model
            .thread
            .as_ref()
            .and_then(|state| state.last_finished_turn())
            .map(|run| run.id.clone());
        if let Some(run_id) = latest {
            self.start_fork(ForkPoint::After { run_id });
        }
    }

    fn start_fork(&mut self, point: ForkPoint) {
        if !self.can_fork() {
            return;
        }
        let Some(source) = self.model.selected_thread.clone() else {
            return;
        };
        let fork_id = ThreadId::new();
        self.outbox.push(ClientCommand::ForkThread(ThreadForkInput {
            thread_id: source.clone(),
            fork_id: fork_id.clone(),
            point,
        }));
        self.view.forking = Some(Forking { source, fork_id });
    }

    pub(super) fn observe_fork(&mut self, update: &ClientUpdate) {
        match update {
            ClientUpdate::ThreadForked { fork_id, result } => {
                let Some(fork) = self
                    .view
                    .forking
                    .take_if(|forking| forking.fork_id == *fork_id)
                else {
                    return;
                };
                if result.is_err() {
                    return;
                }
                if self.model.selected_thread == Some(fork.source) {
                    self.open_thread(fork.fork_id, None);
                }
            }
            ClientUpdate::Disconnected if self.view.forking.take().is_some() => {
                self.model.push_error(
                    "The connection was lost while branching. If the branch was made, it will be in the sidebar."
                        .into(),
                );
            }
            _ => {}
        }
    }
}
