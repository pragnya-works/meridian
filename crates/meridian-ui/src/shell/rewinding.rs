use super::Shell;
use super::view_state::ComposerKey;
use crate::client::{ClientCommand, ClientUpdate};
use crate::composer::Draft;
use crate::model::ConnectionState;
use crate::revert::RevertDialog;
use crate::timeline::RewindAction;
use meridian_core::domain::{RewindPhase, ThreadState};
use meridian_core::git::GitAction;
use meridian_core::ids::{RunId, ThreadId};
use meridian_server::transport::ThreadRewindInput;

pub(super) struct Rewinding {
    thread_id: ThreadId,
    run_id: RunId,
}

pub(super) struct HandedBack {
    thread_id: ThreadId,
    text: String,
    files: usize,
    undoing: bool,
}

impl HandedBack {
    fn untouched(&self, draft: &Draft) -> bool {
        draft.text == self.text && (draft.is_preparing() || draft.files.len() == self.files)
    }
}

impl Shell {
    pub(super) fn can_rewind(&self) -> bool {
        self.model.connection == ConnectionState::Connected
            && self.model.thread.as_ref().is_some_and(is_still)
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
                self.view.rewinding = Some(Rewinding { thread_id, run_id });
            }
            RewindAction::WithFiles(run_id) => {
                if let Some(checkpoint) = state.rewind_files_start(&run_id) {
                    let dialog =
                        RevertDialog::open_for_rewind(checkpoint, &run_id, &mut self.outbox);
                    self.view.revert = Some(dialog);
                    self.view.rewinding = Some(Rewinding { thread_id, run_id });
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
        self.outbox.push(ClientCommand::UndoRewind {
            thread_id: thread_id.clone(),
        });
        if let Some(handed) = &mut self.view.handed_back
            && handed.thread_id == *thread_id
        {
            handed.undoing = true;
        }
    }

    fn take_back_undone_message(&mut self) {
        let Some(state) = self.model.thread.as_ref() else {
            return;
        };
        let undone = |handed: &mut HandedBack| {
            handed.undoing
                && state
                    .thread
                    .as_ref()
                    .is_some_and(|thread| thread.id == handed.thread_id && thread.rewind.is_none())
        };
        let Some(handed) = self.view.handed_back.take_if(undone) else {
            return;
        };
        let key = ComposerKey::Thread(handed.thread_id.clone());
        if self
            .view
            .composers
            .get(&key)
            .is_some_and(|draft| handed.untouched(draft))
        {
            self.view.composers.remove(&key);
        }
    }

    pub(super) fn observe_rewind(&mut self, update: &ClientUpdate) {
        if let ClientUpdate::ThreadRewound {
            thread_id,
            result: Err(_),
        } = update
        {
            self.view
                .rewinding
                .take_if(|rewinding| rewinding.thread_id == *thread_id);
        }
    }

    pub(super) fn forget_rewind(&mut self, thread_id: &ThreadId) {
        self.view
            .rewinding
            .take_if(|rewinding| rewinding.thread_id == *thread_id);
        self.view
            .handed_back
            .take_if(|handed| handed.thread_id == *thread_id);
    }

    pub(super) fn hand_back_rewound_message(&mut self, context: &egui::Context) {
        self.take_back_undone_message();
        let Some(rewinding) = &self.view.rewinding else {
            return;
        };
        let Some(state) = self.model.thread.as_ref() else {
            return;
        };
        let Some(thread) = state
            .thread
            .as_ref()
            .filter(|thread| thread.id == rewinding.thread_id)
        else {
            return;
        };
        let Some(rewind) = thread
            .rewind
            .as_ref()
            .filter(|rewind| rewind.phase == RewindPhase::Rewound)
        else {
            return;
        };
        let hidden = |id: &RunId| state.rewound.runs.iter().find(|run| run.id == *id);
        if hidden(&rewinding.run_id).is_none_or(|run| run.rewound_by() != Some(rewind.id.as_str()))
        {
            return;
        }
        let message = hidden(&rewind.run_id)
            .and_then(|run| run.trigger_message_id.as_ref())
            .and_then(|id| state.rewound.messages.iter().find(|m| m.id == *id));
        let key = ComposerKey::Thread(rewinding.thread_id.clone());
        let handed = self
            .view
            .handed_back
            .as_ref()
            .filter(|handed| handed.thread_id == rewinding.thread_id);
        let free = self.view.composers.get(&key).is_none_or(|draft| {
            draft.is_empty() || handed.is_some_and(|handed| handed.untouched(draft))
        });
        if let Some(message) = message.filter(|_| free) {
            let files = (!message.attachments.is_empty())
                .then(|| self.preview_jobs.reopen(context, message, &self.image_jobs));
            self.view.handed_back = Some(HandedBack {
                thread_id: rewinding.thread_id.clone(),
                text: message.text.clone(),
                files: message.attachments.len(),
                undoing: false,
            });
            let draft = Draft::reopened(message.text.clone(), files);
            self.view.composers.insert(key, draft);
            self.view.focus_composer = true;
            context.request_repaint();
        }
        self.view.rewinding = None;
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
