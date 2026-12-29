use super::Shell;
use super::view_state::ComposerKey;
use crate::client::{ClientCommand, ClientUpdate};
use crate::composer::Draft;
use crate::model::ConnectionState;
use crate::revert::RevertDialog;
use crate::timeline::RewindAction;
use meridian_core::domain::{RewindPhase, ThreadState};
use meridian_core::git::GitAction;
use meridian_core::ids::{CheckpointId, CommandId, RunId, ThreadId};
use meridian_core::orchestration::DomainEventKind;
use meridian_core::revert::RevertStatus;
use meridian_server::transport::ThreadRewindInput;

pub(super) enum Rewinding {
    Requested(RunId, Option<CheckpointId>),
    WaitingForDraft(RunId),
    Undoing(CommandId),
}

impl Rewinding {
    pub(super) fn requested(input: &ThreadRewindInput) -> Self {
        Self::Requested(
            input.run_id.clone(),
            input
                .files
                .as_ref()
                .map(|files| files.checkpoint_id.clone()),
        )
    }
}

pub(super) struct HandedBack {
    id: CommandId,
    run_id: RunId,
    text: String,
}

impl HandedBack {
    fn untouched(&self, draft: &Draft) -> bool {
        draft.text == self.text && draft.has_original_files()
    }
}

impl Shell {
    pub(super) fn rewind_pending(&self, id: &ThreadId) -> bool {
        matches!(
            self.view.rewinding.get(id),
            Some(Rewinding::Requested(..) | Rewinding::Undoing(_))
        )
    }

    pub(super) fn can_rewind(&self) -> bool {
        self.model.connection == ConnectionState::Connected
            && self.model.thread.as_ref().is_some_and(|state| {
                is_still(state)
                    && state
                        .thread
                        .as_ref()
                        .is_some_and(|thread| !self.rewind_pending(&thread.id))
            })
    }

    pub(super) fn act_on_rewind(&mut self, action: RewindAction) {
        let Some(state) = self.model.thread.as_ref().filter(|_| self.can_rewind()) else {
            return;
        };
        let Some(thread_id) = state.thread.as_ref().map(|thread| thread.id.clone()) else {
            return;
        };
        match action {
            RewindAction::Conversation(run_id) => {
                self.outbox
                    .push(ClientCommand::RewindThread(ThreadRewindInput {
                        thread_id: thread_id.clone(),
                        run_id: run_id.clone(),
                        files: None,
                    }));
                self.view
                    .rewinding
                    .insert(thread_id, Rewinding::Requested(run_id, None));
            }
            RewindAction::WithFiles(run_id) => {
                if let Some(checkpoint) = state.rewind_files_start(&run_id) {
                    let dialog =
                        RevertDialog::open_for_rewind(checkpoint, &run_id, &mut self.outbox);
                    self.view.revert = Some(dialog);
                }
            }
            RewindAction::FilesOnly(run_id) => {
                if let Some(checkpoint) = state.rewind_files_start(&run_id) {
                    self.view.revert = Some(RevertDialog::open(checkpoint, &mut self.outbox));
                }
            }
        }
    }

    pub(super) fn undo_rewind(&mut self, thread_id: &ThreadId) {
        let Some(rewind) = self
            .model
            .thread
            .as_ref()
            .and_then(|state| state.thread.as_ref())
            .filter(|thread| thread.id == *thread_id)
            .and_then(|thread| thread.rewind.as_ref())
        else {
            return;
        };
        self.outbox.push(ClientCommand::UndoRewind {
            thread_id: thread_id.clone(),
            rewind_id: rewind.id.clone(),
        });
        self.view
            .rewinding
            .insert(thread_id.clone(), Rewinding::Undoing(rewind.id.clone()));
    }

    pub(super) fn observe_rewind(&mut self, update: &ClientUpdate) {
        match update {
            ClientUpdate::ThreadRewound {
                thread_id,
                result: Err(_),
            } => {
                self.view.rewinding.remove(thread_id);
            }
            ClientUpdate::Disconnected => self
                .view
                .rewinding
                .retain(|_, pending| matches!(pending, Rewinding::WaitingForDraft(_))),
            ClientUpdate::Events(events) => {
                for event in events {
                    let DomainEventKind::CheckpointUpdated { checkpoint } = &event.event.kind
                    else {
                        continue;
                    };
                    let Some(revert) = &checkpoint.revert else {
                        continue;
                    };
                    let id = &checkpoint.thread_id;
                    let failed = match self.view.rewinding.get(id) {
                        Some(Rewinding::Requested(_, Some(expected))) => {
                            expected == &checkpoint.id && revert.status == RevertStatus::Failed
                        }
                        Some(Rewinding::Undoing(_)) => {
                            revert.status == RevertStatus::Reverted && revert.error.is_some()
                        }
                        _ => false,
                    };
                    if failed {
                        self.view.rewinding.remove(id);
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn forget_rewind(&mut self, thread_id: &ThreadId) {
        self.view.rewinding.remove(thread_id);
        self.view.handed_back.remove(thread_id);
    }

    pub(super) fn hand_back_rewound_message(&mut self, context: &egui::Context) {
        let Some(state) = self.model.thread.as_ref() else {
            return;
        };
        let Some(thread) = &state.thread else {
            return;
        };
        let id = &thread.id;
        let Some(pending) = self.view.rewinding.get(id) else {
            return;
        };
        let key = ComposerKey::Thread(id.clone());
        let handed = self.view.handed_back.get(id);
        let draft = self.view.composers.get(&key);
        let untouched =
            handed.is_some_and(|handed| draft.is_some_and(|draft| handed.untouched(draft)));
        let run_id = match pending {
            Rewinding::Undoing(expected) => {
                if thread
                    .rewind
                    .as_ref()
                    .is_none_or(|rewind| rewind.id != *expected)
                {
                    if thread.rewind.is_none()
                        && untouched
                        && handed.is_some_and(|handed| {
                            handed.id == *expected
                                && state.runs.iter().any(|run| run.id == handed.run_id)
                        })
                    {
                        self.view.composers.remove(&key);
                    }
                    self.view.rewinding.remove(id);
                    self.view.handed_back.remove(id);
                }
                return;
            }
            Rewinding::Requested(run, _) | Rewinding::WaitingForDraft(run) => run,
        };
        let Some(rewind) = thread
            .rewind
            .as_ref()
            .filter(|rewind| rewind.phase == RewindPhase::Rewound)
        else {
            if matches!(pending, Rewinding::WaitingForDraft(_)) {
                self.view.rewinding.remove(id);
            }
            return;
        };
        let Some(run) = state
            .rewound
            .runs
            .iter()
            .find(|run| run.id == *run_id && run.rewound_by() == Some(rewind.id.as_str()))
        else {
            return;
        };
        if !untouched && draft.is_some_and(|draft| !draft.is_empty()) {
            if !matches!(pending, Rewinding::WaitingForDraft(_)) {
                self.view
                    .rewinding
                    .insert(id.clone(), Rewinding::WaitingForDraft(run_id.clone()));
            }
            return;
        }
        self.view.rewinding.remove(id);
        if let Some(message) = run
            .trigger_message_id
            .as_ref()
            .and_then(|id| state.rewound.messages.iter().find(|m| m.id == *id))
        {
            let files = (!message.attachments.is_empty())
                .then(|| self.preview_jobs.reopen(context, message, &self.image_jobs));
            self.view.handed_back.insert(
                id.clone(),
                HandedBack {
                    id: rewind.id.clone(),
                    run_id: run.id.clone(),
                    text: message.text.clone(),
                },
            );
            self.view
                .composers
                .insert(key, Draft::reopened(message.text.clone(), files));
            self.view.focus_composer = true;
            context.request_repaint();
        }
    }
}

fn is_still(state: &ThreadState) -> bool {
    state
        .thread
        .as_ref()
        .is_some_and(|thread| thread.archived_at.is_none())
        && state.active_run().is_none()
        && !state.is_reverting()
        && !state.is_rewinding()
        && !state.git_operations.iter().any(|operation| {
            matches!(operation.action, GitAction::Commit { .. }) && !operation.status.is_terminal()
        })
}
