use super::view_state::{ComposerKey, CustomModelDialog, PendingMessage};
use super::{BRANCH_REFRESH_INTERVAL, Shell};
use crate::client::{ClientCommand, ClientUpdate};
use crate::composer::Draft;
use crate::model::ConnectionState;
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::DomainEventKind;
use meridian_server::terminal::{TerminalCloseInput, TerminalOpenInput};
use std::time::Instant;

impl Shell {
    pub fn apply(&mut self, update: ClientUpdate) {
        self.view.inspector.observe(&update);
        if let ClientUpdate::WorkspaceBranch { cwd, branch } = update {
            if let Some(status) = self.view.branches.get_mut(&cwd) {
                status.name = branch;
                status.refresh_at = Some(Instant::now() + BRANCH_REFRESH_INTERVAL);
            }
            return;
        }
        if let Some(palette) = &mut self.view.palette {
            palette.apply(&update);
        }
        self.view.question_drafts.observe(&update);
        self.view.queue_edit.observe(&update);
        self.view.agent_drafts.observe(&update);
        self.observe_fork(&update);
        self.observe_rewind(&update);
        if let Some(dialog) = &mut self.view.delete_project
            && dialog.apply(&update)
        {
            return;
        }
        if let Some(dialog) = &mut self.view.revert
            && !dialog.apply(&update)
        {
            self.view.revert = None;
        }
        if let ClientUpdate::ProjectDeleted(project_id) = &update {
            self.forget_project_view(project_id);
        }
        match &update {
            ClientUpdate::TerminalOpened { thread_id, result } => match result {
                Ok(snapshot) => {
                    if let Some(terminal) = self.view.terminals.get_mut(thread_id) {
                        if !terminal.attach(snapshot) {
                            terminal.reattach();
                            let (rows, cols) = terminal.dimensions();
                            self.outbox
                                .push(ClientCommand::OpenTerminal(TerminalOpenInput {
                                    thread_id: thread_id.clone(),
                                    rows,
                                    cols,
                                }));
                        }
                    } else {
                        self.outbox
                            .push(ClientCommand::CloseTerminal(TerminalCloseInput {
                                thread_id: thread_id.clone(),
                            }));
                    }
                }
                Err(message) if self.model.connection != ConnectionState::Disconnected => {
                    self.view.terminals.remove(thread_id);
                    self.model.apply(ClientUpdate::Error(format!(
                        "Couldn’t open terminal: {message}"
                    )));
                }
                Err(_) => {}
            },
            ClientUpdate::Terminal(event) => {
                let thread_id = match event {
                    meridian_server::terminal::TerminalEvent::Output { thread_id, .. }
                    | meridian_server::terminal::TerminalEvent::Exit { thread_id, .. } => thread_id,
                };
                if let Some(terminal) = self.view.terminals.get_mut(thread_id) {
                    terminal.observe(event);
                }
            }
            ClientUpdate::Connected => {
                for (thread_id, terminal) in &mut self.view.terminals {
                    if !terminal.running {
                        continue;
                    }
                    terminal.reattach();
                    let (rows, cols) = terminal.dimensions();
                    self.outbox
                        .push(ClientCommand::OpenTerminal(TerminalOpenInput {
                            thread_id: thread_id.clone(),
                            rows,
                            cols,
                        }));
                }
            }
            ClientUpdate::TerminalSyncRequired => {
                for (thread_id, terminal) in &mut self.view.terminals {
                    if !terminal.running || !terminal.output_lost() {
                        continue;
                    }
                    let (rows, cols) = terminal.dimensions();
                    self.outbox
                        .push(ClientCommand::OpenTerminal(TerminalOpenInput {
                            thread_id: thread_id.clone(),
                            rows,
                            cols,
                        }));
                }
            }
            _ => {}
        }
        match &update {
            ClientUpdate::MessageSent { message_id, result } => {
                self.settle_message(message_id, result.is_ok());
            }
            ClientUpdate::Events(events) => {
                for event in events {
                    match &event.event.kind {
                        DomainEventKind::MessageUpdated { message } => {
                            self.settle_message(&message.id, true);
                        }
                        DomainEventKind::ThreadDeleted => {
                            self.forget_thread_view(&event.event.thread_id);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if matches!(update, ClientUpdate::Disconnected) {
            self.view.branches.clear();
            let mut restored = false;
            for (message_id, message) in std::mem::take(&mut self.view.pending_messages) {
                let committed =
                    self.model.thread.as_ref().is_some_and(|state| {
                        state.messages.iter().any(|saved| saved.id == message_id)
                    });
                if !committed {
                    self.restore_message_draft(message);
                    restored = true;
                }
            }
            if restored {
                self.model.apply(ClientUpdate::Error("Delivery could not be confirmed. Check the thread before resending the restored draft.".into()));
            }
        }
        if let Some(settings) = &mut self.view.settings
            && let Some(command) = settings.apply(&update)
        {
            self.outbox.push(command);
        }
        if let Some(CustomModelDialog::List(list)) = &mut self.view.custom_model {
            match &update {
                ClientUpdate::CustomModelsListed(result) => {
                    *list = Some(result.clone());
                }
                ClientUpdate::Disconnected if list.is_none() => {
                    *list = Some(Err("Disconnected before saved models could load.".into()));
                }
                ClientUpdate::Connected => {
                    if !matches!(list, Some(Ok(_))) {
                        *list = None;
                    }
                    self.outbox.push(ClientCommand::ListCustomModels);
                }
                _ => {}
            }
        }
        if let Some(CustomModelDialog::Form(form)) = &mut self.view.custom_model {
            match &update {
                ClientUpdate::CustomModelAdded(Ok(id)) => {
                    form.saved(id.clone());
                    return;
                }
                ClientUpdate::CustomModelAdded(Err(message)) => {
                    form.failed(message.clone());
                    return;
                }
                ClientUpdate::CustomModelTested(result) => {
                    form.tested(result.clone());
                    return;
                }
                ClientUpdate::CustomModelUpdated(Ok(id)) => form.saved(id.clone()),
                ClientUpdate::CustomModelUpdated(Err(message)) => {
                    form.failed(message.clone());
                    return;
                }
                ClientUpdate::Disconnected => form.disconnected(),
                _ => {}
            }
        }
        if self
            .view
            .adds
            .observe(&update, &mut self.model, self.motion, &mut self.outbox)
        {
            return;
        }
        let commands = self.model.apply(update);
        self.outbox.extend(commands);
        if let Some(id) = self.view.adds.confirm(&self.model) {
            self.start_draft(Some(id));
        }
    }

    pub(super) fn reconcile_queue_edit(&mut self) {
        let Some(unsaved) = self
            .model
            .thread
            .as_ref()
            .and_then(|state| self.view.queue_edit.reconcile(state))
        else {
            return;
        };
        self.view
            .composers
            .entry(ComposerKey::Thread(unsaved.thread_id))
            .or_default()
            .restore(Draft::from_text(unsaved.text));
        self.view.focus_composer = true;
        let commands = self.model.apply(ClientUpdate::Error(
            "The queued message was sent before your edit was saved. Your edited text is in the composer."
                .into(),
        ));
        self.outbox.extend(commands);
    }

    fn restore_message_draft(&mut self, message: PendingMessage) {
        self.view
            .composers
            .entry(message.key)
            .or_default()
            .restore(message.draft);
    }

    fn settle_message(&mut self, id: &MessageId, accepted: bool) {
        let Some(message) = self.view.pending_messages.remove(id) else {
            return;
        };
        if !accepted {
            self.restore_message_draft(message);
        } else if matches!(message.key, ComposerKey::Draft(_))
            && self.composer_key().as_ref() == Some(&message.key)
            && self
                .view
                .composers
                .get(&message.key)
                .is_none_or(Draft::is_empty)
        {
            self.outbox
                .extend(self.model.select_thread(message.thread_id));
        }
    }

    fn forget_thread_view(&mut self, thread_id: &ThreadId) {
        self.view
            .composers
            .remove(&ComposerKey::Thread(thread_id.clone()));
        self.view
            .pending_messages
            .retain(|_, pending| &pending.thread_id != thread_id);
        self.view
            .rename
            .take_if(|rename| &rename.thread_id == thread_id);
        self.view.delete.take_if(|id| id == thread_id);
        self.view.terminals.remove(thread_id);
        self.view.agent_drafts.forget(thread_id);
        self.forget_rewind(thread_id);
    }

    fn forget_project_view(&mut self, project_id: &ProjectId) {
        let threads = self.model.threads.iter();
        let threads = threads.filter(|thread| &thread.project_id == project_id);
        for thread_id in threads.map(|thread| thread.id.clone()).collect::<Vec<_>>() {
            self.forget_thread_view(&thread_id);
        }
        self.view
            .composers
            .remove(&ComposerKey::Draft(project_id.clone()));
        self.view.collapsed_projects.remove(project_id);
    }

    pub(super) fn composer_sending(&self, key: &ComposerKey) -> bool {
        self.view
            .pending_messages
            .values()
            .any(|pending| &pending.key == key)
    }
}
