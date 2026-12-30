use super::{Activity, AppModel, ConnectionState, PendingLoad};
use crate::client::ClientCommand;
use meridian_core::domain::ThreadState;
use meridian_core::ids::ThreadId;

impl AppModel {
    pub fn select_thread(&mut self, thread_id: ThreadId) -> Vec<ClientCommand> {
        if self.selected_thread.as_ref() == Some(&thread_id) {
            return if self.load_error.is_some() {
                self.reload_thread()
            } else {
                vec![]
            };
        }
        if let Some(thread) = self.threads.iter().find(|thread| thread.id == thread_id) {
            self.selected_project = Some(thread.project_id.clone());
        }
        self.selected_thread = Some(thread_id.clone());
        self.oversized_reply = false;
        self.thread = None;
        self.begin_load(thread_id)
    }

    pub fn clear_thread_selection(&mut self) {
        self.selected_thread = None;
        self.oversized_reply = false;
        self.thread = None;
        self.loading = None;
        self.load_error = None;
    }

    pub fn is_loading_thread(&self) -> bool {
        self.loading.is_some()
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn reload_thread(&mut self) -> Vec<ClientCommand> {
        match self.selected_thread.clone() {
            Some(thread_id) => self.begin_load(thread_id),
            None => vec![],
        }
    }

    fn begin_load(&mut self, thread_id: ThreadId) -> Vec<ClientCommand> {
        self.refreshing.remove(&thread_id);
        let load_id = self.next_load_id;
        self.next_load_id += 1;
        self.load_error = None;
        self.loading = Some(PendingLoad {
            thread_id: thread_id.clone(),
            id: load_id,
            events: vec![],
        });
        vec![ClientCommand::LoadThread { thread_id, load_id }]
    }

    pub(super) fn finish_load(
        &mut self,
        thread_id: ThreadId,
        load_id: u64,
        mut state: ThreadState,
    ) {
        let Some(pending) = self
            .loading
            .take_if(|pending| pending.id == load_id && pending.thread_id == thread_id)
        else {
            return;
        };
        if self.deleted.contains(&thread_id) {
            return;
        }
        for event in &pending.events {
            state.apply(event);
        }
        self.activity
            .insert(thread_id, Activity::from_state(&state));
        self.thread = Some(state);
    }

    pub(super) fn fail_load(&mut self, thread_id: ThreadId, load_id: u64, message: String) {
        if self.take_refresh(&thread_id, load_id).is_some() {
            return;
        }
        let Some(pending) = self
            .loading
            .take_if(|pending| pending.id == load_id && pending.thread_id == thread_id)
        else {
            return;
        };
        if let Some(state) = &mut self.thread {
            for event in &pending.events {
                state.apply(event);
            }
            if self.connection != ConnectionState::Disconnected {
                self.push_error(format!(
                    "Couldn’t reload the thread. Select it again to retry. {message}"
                ));
            }
        }
        self.load_error = Some(message);
    }
}
