//! View-independent UI state. Server updates are folded in here so the
//! rendering code only reads; every rule about ordering and staleness lives in
//! one place that tests can drive without a window.

use crate::client::{ClientCommand, ClientUpdate};
use meridian_core::domain::{Project, ProviderRequestKind, Thread, ThreadState};
use meridian_core::ids::{ProjectId, RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{DomainEvent, DomainEventKind};
use meridian_provider::{ModelOption, ProviderDescriptor};
use std::collections::{HashMap, HashSet};

const MAX_ERRORS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Connected,
    Disconnected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelCatalog {
    Loading,
    Ready(Vec<ModelOption>),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadStatus {
    Idle,
    Working,
    NeedsInput,
    NeedsApproval,
}

#[derive(Default)]
struct Activity {
    active_runs: HashSet<RunId>,
    open_requests: HashMap<RuntimeRequestId, ProviderRequestKind>,
}

impl Activity {
    fn from_state(state: &ThreadState) -> Self {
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

    fn observe(&mut self, event: &DomainEvent) {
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

    fn status(&self) -> ThreadStatus {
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

/// A `thread.get` in flight. Events for that thread that arrive meanwhile are
/// replayed onto the response: they are full snapshots, so replay is safe even
/// when the response already includes them.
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
    models: HashMap<String, HashMap<Option<String>, ModelCatalog>>,
    /// Catalogs that are out of date. They stay on screen until the next
    /// request for them loads a fresh copy.
    stale_models: HashSet<(String, Option<String>)>,
    loading: Option<PendingLoad>,
    next_load_id: u64,
    activity: HashMap<ThreadId, Activity>,
    /// Deleted threads, so a list or load that predates a deletion cannot
    /// bring the thread back.
    deleted: HashSet<ThreadId>,
    /// Deleted projects, for the same reason. Project IDs are never reused.
    deleted_projects: HashSet<ProjectId>,
    /// Threads seen in events since a full thread list was requested, and
    /// whether an event carried the thread itself. The list may predate them,
    /// so they survive it; any other thread it omits was deleted while this
    /// client was not listening.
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
            stale_models: HashSet::new(),
            loading: None,
            next_load_id: 1,
            activity: HashMap::new(),
            deleted: HashSet::new(),
            deleted_projects: HashSet::new(),
            listing: None,
        }
    }
}

impl AppModel {
    /// Folds one client update into the model and returns follow-up commands.
    pub fn apply(&mut self, update: ClientUpdate) -> Vec<ClientCommand> {
        match update {
            ClientUpdate::Connected => {
                self.connection = ConnectionState::Connected;
                // Every connection starts with a full refresh.
                self.listing = Some(HashMap::new());
            }
            ClientUpdate::Disconnected => self.connection = ConnectionState::Disconnected,
            ClientUpdate::Error(error)
            | ClientUpdate::ProjectCreationFailed { message: error, .. }
            | ClientUpdate::ProjectDeletionFailed { message: error, .. } => self.push_error(error),
            ClientUpdate::ProjectDeleted(project_id) => self.forget_project(project_id),
            ClientUpdate::MessageSent {
                result: Err(error), ..
            } => self.push_error(error),
            ClientUpdate::MessageSent { result: Ok(()), .. } => {}
            ClientUpdate::TerminalOpened { .. }
            | ClientUpdate::Terminal(_)
            | ClientUpdate::TerminalSyncRequired
            | ClientUpdate::UserInputResolved { .. }
            | ClientUpdate::QueuedRunEdited { .. }
            | ClientUpdate::WorkspaceBranch { .. }
            | ClientUpdate::WorkspaceFile { .. }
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
                    // Some changes, like the agent that ran a turn, leave
                    // `updated_at` alone, so a tie goes to the event.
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
                if let Some(catalogs) = self.models.get(&id) {
                    self.stale_models
                        .extend(catalogs.keys().map(|model| (id.clone(), model.clone())));
                }
            }
            ClientUpdate::CustomModelUpdated(Err(error)) => self.push_error(error),
            // The provider's list is read again the next time it is shown;
            // the current one stays visible meanwhile. Lists for a chosen
            // model hold that model's own reasoning levels and stay as they are.
            ClientUpdate::ProviderChanged(id) => {
                if self
                    .models
                    .get(&id)
                    .is_some_and(|catalogs| catalogs.contains_key(&None))
                {
                    self.stale_models.insert((id, None));
                }
            }
            ClientUpdate::AgentsChanged { .. }
            | ClientUpdate::AgentProbed(_)
            | ClientUpdate::AccountUsage { .. } => {}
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
                    .insert(model, catalog);
            }
            ClientUpdate::ThreadState {
                thread_id,
                load_id,
                state,
            } => self.finish_load(thread_id, load_id, *state),
            ClientUpdate::Events(events) => {
                for stored in events {
                    self.apply_event(stored.event);
                }
            }
            ClientUpdate::ResyncRequired => {
                self.listing = Some(HashMap::new());
                let mut commands = vec![ClientCommand::Refresh];
                if let Some(thread_id) = self.selected_thread.clone() {
                    commands.extend(self.begin_load(thread_id));
                }
                return commands;
            }
        }
        vec![]
    }

    pub fn select_thread(&mut self, thread_id: ThreadId) -> Vec<ClientCommand> {
        if self.selected_thread.as_ref() == Some(&thread_id) {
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

    pub fn is_loading_thread(&self) -> bool {
        self.loading.is_some()
    }

    pub fn thread_status(&self, thread_id: &ThreadId) -> ThreadStatus {
        self.activity
            .get(thread_id)
            .map_or(ThreadStatus::Idle, Activity::status)
    }

    pub fn provider(&self, instance_id: &str) -> Option<&ProviderDescriptor> {
        self.providers
            .iter()
            .find(|provider| provider.instance_id == instance_id)
    }

    pub fn models(&self, provider_instance_id: &str) -> Option<&ModelCatalog> {
        self.models.get(provider_instance_id)?.get(&None)
    }

    pub fn selected_model_options(&self, provider: &str, model: &str) -> Option<&ModelCatalog> {
        self.models.get(provider)?.get(&Some(model.to_owned()))
    }

    pub fn ensure_models(
        &mut self,
        provider_instance_id: &str,
        cwd: Option<String>,
    ) -> Option<ClientCommand> {
        self.ensure_model_catalog(provider_instance_id, None, cwd)
    }

    pub fn ensure_model_catalog(
        &mut self,
        provider_instance_id: &str,
        model: Option<String>,
        cwd: Option<String>,
    ) -> Option<ClientCommand> {
        let stale = self
            .stale_models
            .remove(&(provider_instance_id.to_owned(), model.clone()));
        let catalogs = self
            .models
            .entry(provider_instance_id.to_owned())
            .or_default();
        if catalogs.contains_key(&model) && !stale {
            return None;
        }
        catalogs
            .entry(model.clone())
            .or_insert(ModelCatalog::Loading);
        Some(ClientCommand::LoadModels {
            provider_instance_id: provider_instance_id.to_owned(),
            model,
            cwd,
        })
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
        self.loading = Some(PendingLoad {
            thread_id: thread_id.clone(),
            id: load_id,
            events: vec![],
        });
        vec![ClientCommand::LoadThread { thread_id, load_id }]
    }

    fn finish_load(&mut self, thread_id: ThreadId, load_id: u64, mut state: ThreadState) {
        // A → B → A can leave two requests for A in flight. Only the latest
        // one owns the events buffered since the current selection began.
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

    fn apply_event(&mut self, event: DomainEvent) {
        if event.kind == DomainEventKind::ThreadDeleted {
            self.forget_thread(event.thread_id);
            return;
        }
        if self.deleted.contains(&event.thread_id) {
            return;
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
        if self.selected_thread.as_ref() == Some(&thread_id) {
            self.clear_thread_selection();
        }
        self.deleted.insert(thread_id);
    }

    /// The server removed the project with all of its threads in one commit,
    /// so they all go now rather than as their deletion events arrive.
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

    /// List responses merge into what events already delivered, keeping
    /// whichever snapshot is newer. A deleted thread never comes back.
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};
    use meridian_core::domain::{
        InteractionMode, ModelSelection, PermissionDecision, ProviderRequestKind, RuntimeMode,
    };
    use meridian_core::ids::{CommandId, MessageId};
    use meridian_core::orchestration::{
        MessageInput, OrchestrationCommand, Orchestrator, TerminalRunStatus,
    };
    use meridian_store::StoredEvent;

    struct Fixture {
        state: ThreadState,
        sequence: i64,
        clock: chrono::DateTime<Utc>,
        reply_id: MessageId,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                state: ThreadState::default(),
                sequence: 0,
                clock: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
                reply_id: MessageId::new(),
            }
        }

        fn run(&mut self, command: OrchestrationCommand) -> Vec<StoredEvent> {
            self.clock += Duration::seconds(1);
            let decision = Orchestrator::decide(&self.state, &command, self.clock).unwrap();
            decision
                .events
                .into_iter()
                .map(|event| {
                    self.state.apply(&event);
                    self.sequence += 1;
                    StoredEvent {
                        sequence: self.sequence,
                        event,
                    }
                })
                .collect()
        }

        fn thread_id(&self) -> ThreadId {
            self.state.thread.as_ref().unwrap().id.clone()
        }

        fn run_id(&self) -> RunId {
            self.state.runs.last().unwrap().id.clone()
        }

        fn create(&mut self, text: &str) -> Vec<StoredEvent> {
            self.run(OrchestrationCommand::ThreadCreate {
                command_id: CommandId::new(),
                thread_id: ThreadId::new(),
                project_id: ProjectId::new(),
                title: "Thread".to_owned(),
                model_selection: ModelSelection {
                    provider_instance_id: "replay".to_owned(),
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: Some(MessageInput {
                    message_id: MessageId::new(),
                    text: text.to_owned(),
                    attachments: vec![],
                    output_schema: None,
                }),
            })
        }

        fn assistant(&mut self, text: &str) -> Vec<StoredEvent> {
            let (thread_id, run_id) = (self.thread_id(), self.run_id());
            self.run(OrchestrationCommand::ProviderAssistantMessage {
                command_id: CommandId::new(),
                thread_id,
                run_id,
                message_id: self.reply_id.clone(),
                text: text.to_owned(),
                delta: true,
                stream_timing: None,
            })
        }

        fn finish(&mut self) -> Vec<StoredEvent> {
            let (thread_id, run_id) = (self.thread_id(), self.run_id());
            self.run(OrchestrationCommand::ProviderTurnFinished {
                command_id: CommandId::new(),
                thread_id,
                run_id,
                status: TerminalRunStatus::Completed,
                error: None,
            })
        }
    }

    fn assistant_text(model: &AppModel) -> String {
        model
            .thread
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .filter(|message| message.role == meridian_core::domain::MessageRole::Assistant)
            .map(|message| message.text.clone())
            .collect()
    }

    #[test]
    fn events_during_a_thread_load_are_replayed_onto_the_snapshot() {
        let mut fixture = Fixture::new();
        let mut model = AppModel::default();
        let created = fixture.create("hello");
        model.apply(ClientUpdate::Events(created));
        let thread_id = fixture.thread_id();

        let commands = model.select_thread(thread_id.clone());
        assert!(
            matches!(commands.as_slice(), [ClientCommand::LoadThread { thread_id: id, .. }] if *id == thread_id)
        );
        let snapshot = fixture.state.clone();
        model.apply(ClientUpdate::Events(fixture.assistant("Hi")));
        model.apply(ClientUpdate::Events(fixture.assistant(" there")));
        assert!(
            model.thread.is_none(),
            "nothing renders until the load lands"
        );

        model.apply(ClientUpdate::ThreadState {
            load_id: 1,
            thread_id: thread_id.clone(),
            state: Box::new(snapshot),
        });
        assert_eq!(assistant_text(&model), "Hi there");
        assert!(!model.is_loading_thread());

        model.apply(ClientUpdate::Events(fixture.assistant("!")));
        assert_eq!(assistant_text(&model), "Hi there!");
        assert_eq!(model.thread.as_ref(), Some(&fixture.state));
    }

    #[test]
    fn a_late_load_for_a_previous_selection_is_ignored() {
        let mut first = Fixture::new();
        let mut second = Fixture::new();
        let mut model = AppModel::default();
        model.apply(ClientUpdate::Events(first.create("one")));
        model.apply(ClientUpdate::Events(second.create("two")));

        model.select_thread(first.thread_id());
        model.select_thread(second.thread_id());
        model.apply(ClientUpdate::ThreadState {
            load_id: 1,
            thread_id: first.thread_id(),
            state: Box::new(first.state.clone()),
        });
        assert!(model.thread.is_none());
        assert!(model.is_loading_thread());

        model.apply(ClientUpdate::ThreadState {
            load_id: 2,
            thread_id: second.thread_id(),
            state: Box::new(second.state.clone()),
        });
        assert_eq!(model.thread.as_ref(), Some(&second.state));
    }

    #[test]
    fn reopening_a_thread_ignores_the_first_load_and_keeps_buffered_text() {
        let mut first = Fixture::new();
        let mut second = Fixture::new();
        let mut model = AppModel::default();
        model.apply(ClientUpdate::Events(first.create("one")));
        model.apply(ClientUpdate::Events(second.create("two")));
        let snapshot = first.state.clone();

        model.select_thread(first.thread_id());
        model.select_thread(second.thread_id());
        model.select_thread(first.thread_id());
        model.apply(ClientUpdate::ThreadState {
            load_id: 1,
            thread_id: first.thread_id(),
            state: Box::new(snapshot.clone()),
        });
        assert!(model.thread.is_none());
        model.apply(ClientUpdate::Events(first.assistant("new text")));
        model.apply(ClientUpdate::ThreadState {
            load_id: 3,
            thread_id: first.thread_id(),
            state: Box::new(snapshot),
        });
        assert_eq!(assistant_text(&model), "new text");
    }

    #[test]
    fn stale_thread_lists_do_not_roll_back_newer_snapshots() {
        let mut fixture = Fixture::new();
        let mut model = AppModel::default();
        fixture.create("hi");
        let stale = fixture.state.thread.clone().unwrap();
        let mut renamed = stale.clone();
        renamed.title = "Renamed".to_owned();
        renamed.updated_at = stale.updated_at + Duration::seconds(5);
        let created_later = {
            let mut other = Fixture::new();
            other.create("later");
            other.state.thread.unwrap()
        };

        model.apply(ClientUpdate::Threads(vec![renamed.clone()]));
        model.apply(ClientUpdate::Threads(vec![stale]));
        model.apply(ClientUpdate::Threads(vec![created_later.clone()]));

        assert_eq!(model.threads.len(), 2, "list responses merge, never drop");
        let kept = model.threads.iter().find(|t| t.id == renamed.id).unwrap();
        assert_eq!(kept.title, "Renamed");
    }

    fn deletion(fixture: &mut Fixture) -> Vec<StoredEvent> {
        let thread_id = fixture.thread_id();
        let run_id = fixture.run_id();
        fixture.run(OrchestrationCommand::RunCancelQueued {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id,
        });
        fixture.run(OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            archived: true,
        });
        fixture.run(OrchestrationCommand::ThreadDelete {
            command_id: CommandId::new(),
            thread_id,
            archived_before: None,
        })
    }

    #[test]
    fn a_deleted_thread_leaves_and_stale_lists_or_loads_cannot_restore_it() {
        let mut fixture = Fixture::new();
        let mut model = AppModel::default();
        model.apply(ClientUpdate::Events(fixture.create("bye")));
        let thread_id = fixture.thread_id();
        let summary = fixture.state.thread.clone().unwrap();
        let snapshot = fixture.state.clone();
        model.select_thread(thread_id.clone());

        model.apply(ClientUpdate::Events(deletion(&mut fixture)));
        assert!(model.threads.is_empty());
        assert_eq!(model.selected_thread, None);
        assert!(!model.is_loading_thread());
        assert_eq!(model.thread_status(&thread_id), ThreadStatus::Idle);

        model.apply(ClientUpdate::ThreadState {
            load_id: 1,
            thread_id: thread_id.clone(),
            state: Box::new(snapshot),
        });
        model.apply(ClientUpdate::Threads(vec![summary]));
        assert!(model.threads.is_empty());
        assert!(model.thread.is_none());
    }

    #[test]
    fn the_first_list_after_connecting_drops_threads_deleted_while_away() {
        let mut gone = Fixture::new();
        let mut kept = Fixture::new();
        let mut created_meanwhile = Fixture::new();
        let mut model = AppModel::default();
        model.apply(ClientUpdate::Events(gone.create("old")));
        model.apply(ClientUpdate::Events(kept.create("still here")));
        model.select_thread(gone.thread_id());

        model.apply(ClientUpdate::Disconnected);
        model.apply(ClientUpdate::Connected);
        // Created after the server read the list, but delivered first.
        model.apply(ClientUpdate::Events(created_meanwhile.create("new")));
        model.apply(ClientUpdate::Threads(vec![
            kept.state.thread.clone().unwrap(),
        ]));
        let mut ids = model
            .threads
            .iter()
            .map(|thread| thread.id.clone())
            .collect::<Vec<_>>();
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        let mut expected = vec![kept.thread_id(), created_meanwhile.thread_id()];
        expected.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        assert_eq!(ids, expected);
        assert_eq!(
            model.selected_thread, None,
            "the deleted selection is cleared"
        );

        // Later lists merge again.
        model.apply(ClientUpdate::Threads(vec![]));
        assert_eq!(model.threads.len(), 2);
    }

    #[test]
    fn thread_status_follows_runs_and_approvals_without_loading_the_thread() {
        let mut fixture = Fixture::new();
        let mut model = AppModel::default();
        model.apply(ClientUpdate::Events(fixture.create("go")));
        let thread_id = fixture.thread_id();
        assert_eq!(model.thread_status(&thread_id), ThreadStatus::Working);

        let request_id = RuntimeRequestId::new();
        let (tid, run_id) = (fixture.thread_id(), fixture.run_id());
        model.apply(ClientUpdate::Events(fixture.run(
            OrchestrationCommand::ProviderPermissionRequest {
                command_id: CommandId::new(),
                thread_id: tid.clone(),
                run_id,
                request_id: request_id.clone(),
                kind: ProviderRequestKind::Command,
                prompt: "run ls".to_owned(),
                payload: None,
            },
        )));
        assert_eq!(model.thread_status(&thread_id), ThreadStatus::NeedsApproval);

        model.apply(ClientUpdate::Events(fixture.run(
            OrchestrationCommand::PermissionResolve {
                command_id: CommandId::new(),
                thread_id: tid,
                request_id,
                decision: PermissionDecision::Accept,
            },
        )));
        assert_eq!(model.thread_status(&thread_id), ThreadStatus::Working);

        model.apply(ClientUpdate::Events(fixture.finish()));
        assert_eq!(model.thread_status(&thread_id), ThreadStatus::Idle);
    }

    #[test]
    fn a_list_read_before_an_event_does_not_restore_the_previous_agent() {
        let mut fixture = Fixture::new();
        let mut model = AppModel::default();
        model.apply(ClientUpdate::Events(fixture.create("hi")));
        let before = fixture.state.thread.clone().unwrap();
        model.apply(ClientUpdate::Connected);
        let (thread_id, run_id) = (fixture.thread_id(), fixture.run_id());
        model.apply(ClientUpdate::Events(fixture.run(
            OrchestrationCommand::ProviderTurnStarted {
                command_id: CommandId::new(),
                thread_id,
                run_id,
            },
        )));

        model.apply(ClientUpdate::Threads(vec![before]));

        assert_eq!(
            model.threads[0].last_provider_instance_id.as_deref(),
            Some("replay")
        );
    }

    #[test]
    fn a_list_still_refreshes_a_thread_that_only_streamed_since() {
        let mut fixture = Fixture::new();
        let mut model = AppModel::default();
        model.apply(ClientUpdate::Events(fixture.create("hi")));
        let mut listed = fixture.state.thread.clone().unwrap();
        listed.last_provider_instance_id = Some("codex".to_owned());
        model.apply(ClientUpdate::Connected);
        model.apply(ClientUpdate::Events(fixture.assistant("delta")));

        model.apply(ClientUpdate::Threads(vec![listed]));

        assert_eq!(model.threads[0].agent_instance_id(), "codex");
    }

    #[test]
    fn resync_reloads_the_selected_thread() {
        let mut fixture = Fixture::new();
        let mut model = AppModel::default();
        model.apply(ClientUpdate::Events(fixture.create("hi")));
        model.select_thread(fixture.thread_id());
        model.apply(ClientUpdate::ThreadState {
            load_id: 1,
            thread_id: fixture.thread_id(),
            state: Box::new(fixture.state.clone()),
        });

        let commands = model.apply(ClientUpdate::ResyncRequired);
        assert!(
            matches!(commands.as_slice(), [ClientCommand::Refresh, ClientCommand::LoadThread { thread_id: id, .. }] if *id == fixture.thread_id())
        );
        assert!(model.is_loading_thread());
    }

    #[test]
    fn an_edited_custom_model_reloads_the_catalog_without_hiding_it() {
        let mut model = AppModel::default();
        model.ensure_models("team-coder", None);
        let ready = ModelCatalog::Ready(vec![ModelOption {
            id: "gateway/model".to_owned(),
            ..Default::default()
        }]);
        model.apply(ClientUpdate::Models {
            model: None,
            provider_instance_id: "team-coder".to_owned(),
            result: Ok(vec![ModelOption {
                id: "gateway/model".to_owned(),
                ..Default::default()
            }]),
        });
        model.apply(ClientUpdate::CustomModelUpdated(Ok("team-coder".into())));
        assert_eq!(model.models("team-coder"), Some(&ready));
        assert!(model.ensure_models("team-coder", None).is_some());
        assert_eq!(model.models("team-coder"), Some(&ready));
        assert!(model.ensure_models("team-coder", None).is_none());
    }

    #[test]
    fn a_provider_change_reloads_its_list_without_hiding_it() {
        let mut model = AppModel::default();
        // Before discovery finished, the agent reported no models.
        model.ensure_models("kiro", None);
        model.apply(ClientUpdate::Models {
            model: None,
            provider_instance_id: "kiro".to_owned(),
            result: Ok(vec![]),
        });
        model.apply(ClientUpdate::ProviderChanged("kiro".into()));
        assert_eq!(model.models("kiro"), Some(&ModelCatalog::Ready(vec![])));
        assert!(model.ensure_models("kiro", None).is_some());
        assert!(model.ensure_models("kiro", None).is_none());
        // A provider whose list was never shown is left alone.
        model.apply(ClientUpdate::ProviderChanged("codex".into()));
        assert_eq!(model.models("codex"), None);
    }

    #[test]
    fn models_are_requested_once_per_provider() {
        let mut model = AppModel::default();
        assert!(model.ensure_models("codex", None).is_some());
        assert!(model.ensure_models("codex", None).is_none());
        assert_eq!(model.models("codex"), Some(&ModelCatalog::Loading));
        model.apply(ClientUpdate::Models {
            model: None,
            provider_instance_id: "codex".to_owned(),
            result: Err("not installed".to_owned()),
        });
        assert_eq!(
            model.models("codex"),
            Some(&ModelCatalog::Failed("not installed".to_owned()))
        );
    }
}
