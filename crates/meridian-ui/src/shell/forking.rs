use super::Shell;
use super::view_state::ComposerKey;
use crate::client::{ClientCommand, ClientUpdate};
use crate::composer::Draft;
use crate::model::ConnectionState;
use crate::timeline::ForkAction;
use meridian_core::ids::{RunId, ThreadId};
use meridian_core::orchestration::ForkPoint;
use meridian_server::transport::ThreadForkInput;

pub(super) struct Forking {
    source: ThreadId,
    fork_id: ThreadId,
    draft: Option<Draft>,
}

impl Shell {
    pub(super) fn can_fork(&self) -> bool {
        self.model.connection == ConnectionState::Connected && self.view.forking.is_none()
    }

    pub(super) fn offers_branch(&self) -> bool {
        self.can_fork() && self.model.can_branch()
    }

    pub(super) fn act_on_fork(&mut self, action: ForkAction, context: &egui::Context) {
        match action {
            ForkAction::Start(point) => self.start_fork(point, None),
            ForkAction::Edit(run_id) => {
                let draft = self.reopened(&run_id, context);
                self.start_fork(ForkPoint::Before { run_id }, draft);
            }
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
            self.start_fork(ForkPoint::After { run_id }, None);
        }
    }

    fn reopened(&self, run_id: &RunId, context: &egui::Context) -> Option<Draft> {
        let state = self.model.thread.as_ref()?;
        let run = state.runs.iter().find(|run| run.id == *run_id)?;
        let id = run.trigger_message_id.as_ref()?;
        let message = state.messages.iter().find(|message| message.id == *id)?;
        let files = (!message.attachments.is_empty())
            .then(|| self.preview_jobs.reopen(context, message, &self.image_jobs));
        Some(Draft::reopened(message.text.clone(), files))
    }

    fn start_fork(&mut self, point: ForkPoint, draft: Option<Draft>) {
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
        self.view.forking = Some(Forking {
            source,
            fork_id,
            draft,
        });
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
                self.hand_over(&fork.fork_id, fork.draft);
                if self.model.selected_thread == Some(fork.source) {
                    self.open_thread(fork.fork_id, None);
                }
            }
            ClientUpdate::Disconnected => {
                let Some(fork) = self.view.forking.take() else {
                    return;
                };
                self.hand_over(&fork.fork_id, fork.draft);
                self.model.push_error(
                    "The connection was lost while branching. If the branch was made, it will be in the sidebar."
                        .into(),
                );
            }
            _ => {}
        }
    }

    fn hand_over(&mut self, fork_id: &ThreadId, draft: Option<Draft>) {
        if let Some(draft) = draft {
            self.view
                .composers
                .insert(ComposerKey::Thread(fork_id.clone()), draft);
        }
    }
}
