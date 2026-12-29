mod activity;
mod catalogs;
#[cfg(test)]
mod tests;

use crate::client::{ClientCommand, ClientUpdate};
use crate::timeline::{AgentControl, AgentDrafts};
use activity::Activity;
use catalogs::CatalogEntry;
pub use catalogs::ModelCatalog;
use meridian_core::domain::{ForkOrigin, Project, RunStatus, Thread, ThreadState};
use meridian_core::ids::{ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEvent, DomainEventKind};
use meridian_provider::ProviderDescriptor;
use std::collections::{HashMap, HashSet};

const MAX_ERRORS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Connected,
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadStatus {
    Idle,
    Working,
    NeedsInput,
    NeedsApproval,
}

struct PendingLoad {
    thread_id: ThreadId,
    id: u64,
    events: Vec<DomainEvent>,
}

pub struct AppModel {
    pub connection: ConnectionState,
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
    pub providers: Vec<ProviderDescriptor>,
    pub selected_project: Option<ProjectId>,
    pub selected_thread: Option<ThreadId>,
    pub thread: Option<ThreadState>,
    pub errors: Vec<String>,
    models: HashMap<String, HashMap<Option<String>, CatalogEntry>>,
    loading: Option<PendingLoad>,
    refreshing: HashMap<ThreadId, PendingLoad>,
    load_error: Option<String>,
    next_load_id: u64,
    activity: HashMap<ThreadId, Activity>,
    deleted: HashSet<ThreadId>,
    deleted_projects: HashSet<ProjectId>,
    listing: Option<HashMap<ThreadId, bool>>,
}

impl Default for AppModel {
    fn default() -> Self {
        Self {
            connection: ConnectionState::Connecting,
            projects: vec![],
            threads: vec![],
            providers: vec![],
            selected_project: None,
            selected_thread: None,
            thread: None,
            errors: vec![],
            models: HashMap::new(),
            loading: None,
            refreshing: HashMap::new(),
            load_error: None,
            next_load_id: 1,
            activity: HashMap::new(),
            deleted: HashSet::new(),
            deleted_projects: HashSet::new(),
            listing: None,
        }
    }
}

pub(crate) fn source_of<'a>(threads: &'a [Thread], origin: &ForkOrigin) -> Option<&'a Thread> {
    threads.iter().find(|thread| thread.id == origin.thread_id)
}

impl AppModel {
    pub fn apply(&mut self, update: ClientUpdate) -> Vec<ClientCommand> {
        match update {
            ClientUpdate::Connected => {
                let returning = self.connection == ConnectionState::Disconnected;
                self.connection = ConnectionState::Connected;
                self.listing = Some(HashMap::new());
                if returning {
                    self.models.clear();
                    return self.catch_up();
                }
            }
            ClientUpdate::Disconnected => self.connection = ConnectionState::Disconnected,
            ClientUpdate::Error(error)
            | ClientUpdate::ProjectCreationFailed { message: error, .. }
            | ClientUpdate::ProjectDeletionFailed { message: error, .. } => self.push_error(error),
            ClientUpdate::ProjectDeleted(project_id) => self.forget_project(project_id),
            ClientUpdate::MessageSent {
                result: Err(error), ..
            } => self.push_error(error),
            ClientUpdate::ThreadForked {
                result: Err(error), ..
            } => self.push_error(format!("Couldn’t branch the thread: {error}")),
            ClientUpdate::MessageSent { result: Ok(()), .. }
            | ClientUpdate::ThreadForked { result: Ok(()), .. }
            | ClientUpdate::ThreadRewound { .. } => {}
            ClientUpdate::TerminalOpened { .. }
            | ClientUpdate::Terminal(_)
            | ClientUpdate::TerminalSyncRequired
            | ClientUpdate::UserInputResolved { .. }
            | ClientUpdate::QueuedRunEdited { .. }
            | ClientUpdate::WorkspaceBranch { .. }
            | ClientUpdate::Folders { .. }
            | ClientUpdate::MessagesFound { .. }
            | ClientUpdate::WorkspaceFile { .. }
            | ClientUpdate::RevertPreview { .. }
            | ClientUpdate::RevertRequested { .. }
            | ClientUpdate::SubAgentMessageSent { .. }
            | ClientUpdate::Git { .. } => {}
            ClientUpdate::Projects(mut projects) => {
                projects.retain(|project| !self.deleted_projects.contains(&project.id));
                self.projects = projects;
                let selection_valid = self
                    .selected_project
                    .as_ref()
                    .is_some_and(|id| self.projects.iter().any(|project| &project.id == id));
                if !selection_valid {
                    self.selected_project = self.projects.first().map(|project| project.id.clone());
                }
            }
            ClientUpdate::Threads(mut threads) => {
                if let Some(seen) = self.listing.take() {
                    let listed = threads
                        .iter()
                        .map(|thread| &thread.id)
                        .collect::<HashSet<_>>();
                    let gone = self
                        .threads
                        .iter()
                        .filter(|thread| {
                            !listed.contains(&thread.id) && !seen.contains_key(&thread.id)
                        })
                        .map(|thread| thread.id.clone())
                        .collect::<Vec<_>>();
                    for thread_id in gone {
                        self.forget_thread(thread_id);
                    }
                    threads.retain(|listed| {
                        seen.get(&listed.id) != Some(&true)
                            || self.threads.iter().any(|thread| {
                                thread.id == listed.id && thread.updated_at < listed.updated_at
                            })
                    });
                }
                for thread in threads {
                    self.upsert_thread(thread);
                }
            }
            ClientUpdate::Providers(providers) => self.providers = providers,
            ClientUpdate::CustomModelAdded(Ok(_)) | ClientUpdate::CustomModelTested(_) => {}
            ClientUpdate::CustomModelAdded(Err(error)) => self.push_error(error),
            ClientUpdate::CustomModelsListed(_) => {}
            ClientUpdate::CustomModelUpdated(Ok(id)) => {
                if let Some(catalogs) = self.models.get_mut(&id) {
                    for entry in catalogs.values_mut() {
                        entry.stale = true;
                    }
                }
            }
            ClientUpdate::CustomModelUpdated(Err(error)) => self.push_error(error),
            ClientUpdate::ProviderChanged(id) => {
                if let Some(entry) = self
                    .models
                    .get_mut(&id)
                    .and_then(|catalogs| catalogs.get_mut(&None))
                {
                    entry.stale = true;
                }
            }
            ClientUpdate::AgentsChanged { .. } | ClientUpdate::AgentProbed(_) => {}
            ClientUpdate::Models {
                provider_instance_id,
                model,
                result,
            } => {
                let catalog = match result {
                    Ok(models) => ModelCatalog::Ready(models),
                    Err(error) => ModelCatalog::Failed(error),
                };
                self.models
                    .entry(provider_instance_id)
                    .or_default()
                    .entry(model)
                    .or_insert_with(|| CatalogEntry::loading(None))
                    .catalog = catalog;
            }
            ClientUpdate::ThreadState {
                thread_id,
                load_id,
                state,
            } => self.finish_load(thread_id, load_id, *state),
            ClientUpdate::ThreadActivity {
                thread_id,
                load_id,
                state,
            } => self.finish_activity(thread_id, load_id, &state),
            ClientUpdate::ThreadLoadFailed {
                thread_id,
                load_id,
                message,
            } => self.fail_load(thread_id, load_id, message),
            ClientUpdate::Events(events) => {
                for stored in events {
                    self.apply_event(stored.event);
                }
            }
            ClientUpdate::ResyncRequired => {
                self.listing = Some(HashMap::new());
                let mut commands = vec![ClientCommand::Refresh];
                commands.extend(self.catch_up());
                return commands;
            }
        }
        vec![]
    }

    pub fn select_thread(&mut self, thread_id: ThreadId) -> Vec<ClientCommand> {
        if self.selected_thread.as_ref() == Some(&thread_id) && self.load_error.is_none() {
            return vec![];
        }
        if let Some(thread) = self.threads.iter().find(|thread| thread.id == thread_id) {
            self.selected_project = Some(thread.project_id.clone());
        }
        self.selected_thread = Some(thread_id.clone());
        self.thread = None;
        self.begin_load(thread_id)
    }

    pub fn clear_thread_selection(&mut self) {
        self.selected_thread = None;
        self.thread = None;
        self.loading = None;
        self.load_error = None;
    }

    pub fn select_project(&mut self, project_id: ProjectId) {
        self.selected_project = Some(project_id);
    }

    pub fn selected_project(&self) -> Option<&Project> {
        let id = self.selected_project.as_ref()?;
        self.projects.iter().find(|project| &project.id == id)
    }

    pub fn project(&self, project_id: &ProjectId) -> Option<&Project> {
        self.projects
            .iter()
            .find(|project| &project.id == project_id)
    }

    pub fn selected_thread_summary(&self) -> Option<&Thread> {
        let id = self.selected_thread.as_ref()?;
        self.threads.iter().find(|thread| &thread.id == id)
    }

    pub(crate) fn origin_title<'a>(&'a self, origin: &'a ForkOrigin) -> &'a str {
        source_of(&self.threads, origin).map_or(&origin.title, |thread| &thread.title)
    }

    pub(crate) fn can_branch(&self) -> bool {
        self.connection == ConnectionState::Connected
            && self
                .thread
                .as_ref()
                .is_some_and(|state| !state.is_reverting())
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

    pub fn thread_status(&self, thread_id: &ThreadId) -> ThreadStatus {
        self.activity
            .get(thread_id)
            .map_or(ThreadStatus::Idle, Activity::status)
    }

    pub(crate) fn agent_control<'a>(
        &self,
        state: &ThreadState,
        drafts: &'a mut AgentDrafts,
    ) -> AgentControl<'a> {
        let agent = state.thread.as_ref().and_then(|thread| {
            let active = state.active_run()?;
            let ends = matches!(active.status, RunStatus::Queued | RunStatus::Interrupting);
            (!ends).then(|| self.provider(&thread.model_selection.provider_instance_id))?
        });
        let can = agent.map(|agent| &agent.capabilities);
        AgentControl {
            drafts,
            connected: self.connection == ConnectionState::Connected,
            working: agent.is_some(),
            stops_any: can.is_some_and(|can| can.stop_sub_agents),
            messages_any: can.is_some_and(|can| can.message_sub_agents),
        }
    }

    pub fn provider(&self, instance_id: &str) -> Option<&ProviderDescriptor> {
        self.providers
            .iter()
            .find(|provider| provider.instance_id == instance_id)
    }

    pub fn dismiss_error(&mut self, index: usize) {
        if index < self.errors.len() {
            self.errors.remove(index);
        }
    }

    pub fn push_error(&mut self, error: String) {
        self.errors.push(error);
        if self.errors.len() > MAX_ERRORS {
            self.errors.remove(0);
        }
    }

    fn begin_load(&mut self, thread_id: ThreadId) -> Vec<ClientCommand> {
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

    fn finish_load(&mut self, thread_id: ThreadId, load_id: u64, mut state: ThreadState) {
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

    fn fail_load(&mut self, thread_id: ThreadId, load_id: u64, message: String) {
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
            self.push_error(format!(
                "Couldn’t reload the thread. Select it again to retry. {message}"
            ));
        }
        self.load_error = Some(message);
    }

    fn apply_event(&mut self, event: DomainEvent) {
        if event.kind == DomainEventKind::ThreadDeleted {
            self.forget_thread(event.thread_id);
            return;
        }
        if self.deleted.contains(&event.thread_id) {
            return;
        }
        if let Some(pending) = self.refreshing.get_mut(&event.thread_id)
            && Activity::follows(&event)
        {
            pending.events.push(event.clone());
        }
        if let Some(seen) = &mut self.listing {
            *seen.entry(event.thread_id.clone()).or_default() |= matches!(
                event.kind,
                DomainEventKind::ThreadCreated { .. } | DomainEventKind::ThreadUpdated { .. }
            );
        }
        self.activity
            .entry(event.thread_id.clone())
            .or_default()
            .observe(&event);
        if let DomainEventKind::ThreadCreated { thread }
        | DomainEventKind::ThreadUpdated { thread } = &event.kind
        {
            self.upsert_thread(thread.clone());
        }
        if self.selected_thread.as_ref() != Some(&event.thread_id) {
            return;
        }
        if let Some(pending) = &mut self.loading
            && pending.thread_id == event.thread_id
        {
            pending.events.push(event);
            return;
        }
        if let Some(state) = &mut self.thread {
            state.apply(&event);
        }
    }

    fn forget_thread(&mut self, thread_id: ThreadId) {
        self.threads.retain(|thread| thread.id != thread_id);
        self.activity.remove(&thread_id);
        self.refreshing.remove(&thread_id);
        if self.selected_thread.as_ref() == Some(&thread_id) {
            self.clear_thread_selection();
        }
        self.deleted.insert(thread_id);
    }

    fn forget_project(&mut self, project_id: ProjectId) {
        let threads = self
            .threads
            .iter()
            .filter(|thread| thread.project_id == project_id)
            .map(|thread| thread.id.clone())
            .collect::<Vec<_>>();
        for thread_id in threads {
            self.forget_thread(thread_id);
        }
        self.projects.retain(|project| project.id != project_id);
        if self.selected_project.as_ref() == Some(&project_id) {
            self.selected_project = self.projects.first().map(|project| project.id.clone());
        }
        self.deleted_projects.insert(project_id);
    }

    fn upsert_thread(&mut self, thread: Thread) {
        if self.deleted.contains(&thread.id) {
            return;
        }
        match self
            .threads
            .iter_mut()
            .find(|existing| existing.id == thread.id)
        {
            Some(existing) if existing.updated_at > thread.updated_at => {}
            Some(existing) => *existing = thread,
            None => self.threads.push(thread),
        }
        self.threads
            .sort_by_key(|thread| std::cmp::Reverse(thread.updated_at));
    }
}
