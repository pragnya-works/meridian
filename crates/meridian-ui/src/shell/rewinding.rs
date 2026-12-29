use super::Shell;
use super::view_state::ComposerKey;
use crate::client::{ClientCommand, ClientUpdate};
use crate::composer::Draft;
use crate::model::ConnectionState;
use crate::revert::RevertDialog;
use crate::timeline::RewindAction;
use meridian_core::domain::{RewindPhase, Run, ThreadState};
use meridian_core::git::GitAction;
use meridian_core::ids::{CheckpointId, CommandId, RunId, ThreadId};
use meridian_core::orchestration::DomainEventKind;
use meridian_core::revert::RevertStatus;
use meridian_server::transport::ThreadRewindInput;

enum Ask {
    Rewind(RunId, Option<CheckpointId>),
    Draft(RunId),
    Undo(CommandId, Option<CheckpointId>),
}

pub(super) struct Rewinding {
    ask: Ask,
    answer_lost: bool,
    applied: bool,
}

impl Rewinding {
    pub(super) fn requested(input: &ThreadRewindInput) -> Self {
        let checkpoint = input.files.as_ref();
        Self::sent(Ask::Rewind(
            input.run_id.clone(),
            checkpoint.map(|files| files.checkpoint_id.clone()),
        ))
    }

    fn sent(ask: Ask) -> Self {
        Self {
            ask,
            answer_lost: false,
            applied: false,
        }
    }

    fn holds_actions(&self) -> bool {
        !self.answer_lost && !matches!(self.ask, Ask::Draft(_))
    }

    fn notice(&mut self, run: &Run) {
        let asked = matches!(&self.ask, Ask::Rewind(id, _) if *id == run.id);
        self.applied |= asked && run.rewound_by().is_some();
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
        self.view
            .rewinding
            .get(id)
            .is_some_and(Rewinding::holds_actions)
    }

    pub(super) fn can_rewind(&self) -> bool {
        self.model.connection == ConnectionState::Connected
            && self.model.thread.as_ref().is_some_and(|state| {
                is_still(state)
                    && state.thread.as_ref().is_some_and(|thread| {
                        !self.rewind_pending(&thread.id)
                            && !self.composer_sending(&ComposerKey::Thread(thread.id.clone()))
                    })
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
                let input = ThreadRewindInput {
                    thread_id: thread_id.clone(),
                    run_id,
                    files: None,
                };
                self.view
                    .rewinding
                    .insert(thread_id, Rewinding::requested(&input));
                self.outbox.push(ClientCommand::RewindThread(input));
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
        let undo = Ask::Undo(rewind.id.clone(), rewind.files.clone());
        self.outbox.push(ClientCommand::UndoRewind {
            thread_id: thread_id.clone(),
            rewind_id: rewind.id.clone(),
        });
        self.view
            .rewinding
            .insert(thread_id.clone(), Rewinding::sent(undo));
    }

    pub(super) fn observe_rewind(&mut self, update: &ClientUpdate) {
        match update {
            ClientUpdate::ThreadRewound {
                thread_id,
                result: Err(_),
            } => {
                self.view.rewinding.remove(thread_id);
            }
            ClientUpdate::Disconnected | ClientUpdate::ResyncRequired => {
                for pending in self.view.rewinding.values_mut() {
                    pending.answer_lost = true;
                }
            }
            ClientUpdate::Events(events) => {
                for event in events {
                    if let DomainEventKind::RunUpdated { run } = &event.event.kind
                        && let Some(pending) = self.view.rewinding.get_mut(&run.thread_id)
                    {
                        pending.notice(run);
                    }
                    let DomainEventKind::CheckpointUpdated { checkpoint } = &event.event.kind
                    else {
                        continue;
                    };
                    let Some(revert) = &checkpoint.revert else {
                        continue;
                    };
                    let id = &checkpoint.thread_id;
                    let failed = match self.view.rewinding.get(id).map(|pending| &pending.ask) {
                        Some(Ask::Rewind(_, Some(expected))) => {
                            expected == &checkpoint.id && revert.status == RevertStatus::Failed
                        }
                        Some(Ask::Undo(_, Some(expected))) => {
                            expected == &checkpoint.id
                                && revert.status == RevertStatus::Reverted
                                && revert.error.is_some()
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
        let waiting = matches!(pending.ask, Ask::Draft(_));
        let gone = waiting || pending.applied;
        let run_id = match &pending.ask {
            Ask::Undo(expected, _) => {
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
            Ask::Rewind(run, _) | Ask::Draft(run) => run,
        };
        let Some(rewind) = thread
            .rewind
            .as_ref()
            .filter(|rewind| rewind.phase == RewindPhase::Rewound)
        else {
            if gone {
                self.view.rewinding.remove(id);
            }
            return;
        };
        let Some(run) = state.rewound.runs.iter().find(|run| run.id == *run_id) else {
            if gone {
                self.view.rewinding.remove(id);
            }
            return;
        };
        if run.rewound_by() != Some(rewind.id.as_str()) {
            self.view.rewinding.remove(id);
            return;
        }
        if !untouched && draft.is_some_and(|draft| !draft.is_empty()) {
            if !waiting {
                let draft = Rewinding::sent(Ask::Draft(run_id.clone()));
                self.view.rewinding.insert(id.clone(), draft);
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
