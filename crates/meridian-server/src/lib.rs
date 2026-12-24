//! Orchestration runtime and client-facing server services.

pub mod agents;
pub mod attachments;
pub mod checkpoint;
pub mod custom_models;
mod database_lock;
mod delegation;
pub mod git;
pub mod hosting;
mod outbox;
mod project_delete;
mod projects;
mod retention;
mod reverts;
pub mod search;
mod source_control;
mod sub_agents;
pub mod terminal;
pub mod transport;
mod turn_context;
mod turn_events;
mod turn_snapshots;
pub mod workspace_files;
pub mod worktree;

pub use delegation::{ADDRESS_VAR, RelayCommand, SERVER_NAME, TOKEN_VAR, relay};

use async_trait::async_trait;
use attachments::{AttachmentCache, AttachmentUpload};
use checkpoint::CheckpointStore;
use chrono::{DateTime, Utc};
use database_lock::DatabaseLock;
use delegation::Delegation;
use outbox::OutboxWorker;
use retention::RetentionSweep;

use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, Project, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{
    CommandRejection, EffectIntent, MessageInput, OrchestrationCommand, Orchestrator,
};
use meridian_core::user_input::Answers;
use meridian_provider::{
    ModelOption, PermissionHandler, PermissionRequest, ProviderDescriptor, ProviderRegistry,
};
use meridian_store::{Store, StoreError, StoredEvent};
pub use project_delete::DeletedProject;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use terminal::TerminalService;
use tokio::sync::{Notify, Semaphore, broadcast, mpsc, oneshot, watch};

#[derive(Debug)]
enum PermissionSlot {
    Waiting(oneshot::Sender<PermissionDecision>),
    /// The user answered before the provider started waiting. Providers
    /// publish a request before awaiting it, so this ordering is possible.
    Resolved(PermissionDecision),
}

#[derive(Clone, Debug, Default)]
pub struct PermissionBroker {
    slots: Arc<Mutex<HashMap<String, PermissionSlot>>>,
    inputs: Arc<Mutex<HashMap<RuntimeRequestId, InputSlot>>>,
}

#[derive(Debug)]
struct InputSlot {
    tx: oneshot::Sender<Option<Answers>>,
    response: Option<Option<Answers>>,
}

impl PermissionBroker {
    fn stage_input(&self, id: &RuntimeRequestId, answers: Option<Answers>) -> bool {
        let mut slots = self.inputs.lock().expect("input broker poisoned");
        let Some(slot) = slots.get_mut(id).filter(|slot| !slot.tx.is_closed()) else {
            return false;
        };
        slot.response = Some(answers);
        true
    }

    fn deliver_input(&self, id: &RuntimeRequestId) -> bool {
        self.inputs
            .lock()
            .expect("input broker poisoned")
            .remove(id)
            .and_then(|slot| slot.response.map(|response| slot.tx.send(response).is_ok()))
            .unwrap_or(false)
    }

    fn clear_input(&self, id: &RuntimeRequestId) {
        self.inputs
            .lock()
            .expect("input broker poisoned")
            .remove(id);
    }

    fn unstage_input(&self, id: &RuntimeRequestId) {
        if let Some(slot) = self
            .inputs
            .lock()
            .expect("input broker poisoned")
            .get_mut(id)
        {
            slot.response = None;
        }
    }

    fn register(&self, key: &str) -> oneshot::Receiver<PermissionDecision> {
        let (tx, rx) = oneshot::channel();
        let mut slots = self.slots.lock().expect("permission broker poisoned");
        match slots.remove(key) {
            Some(PermissionSlot::Resolved(decision)) => {
                let _ = tx.send(decision);
            }
            _ => {
                slots.insert(key.to_owned(), PermissionSlot::Waiting(tx));
            }
        }
        rx
    }

    pub fn resolve(&self, key: &str, decision: PermissionDecision) {
        let mut slots = self.slots.lock().expect("permission broker poisoned");
        match slots.remove(key) {
            Some(PermissionSlot::Waiting(tx)) => {
                let _ = tx.send(decision);
            }
            _ => {
                slots.insert(key.to_owned(), PermissionSlot::Resolved(decision));
            }
        }
    }

    fn abandon(&self, key: &str) {
        let mut slots = self.slots.lock().expect("permission broker poisoned");
        if matches!(slots.get(key), Some(PermissionSlot::Waiting(_))) {
            slots.remove(key);
        }
    }

    pub fn pending_count(&self) -> usize {
        self.slots.lock().expect("permission broker poisoned").len()
    }
}

/// Drops the broker slot when a provider stops waiting, for example after
/// the turn was cancelled.
struct WaiterGuard<'a> {
    broker: &'a PermissionBroker,
    key: String,
}

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        self.broker.abandon(&self.key);
    }
}

#[async_trait]
impl PermissionHandler for PermissionBroker {
    async fn request_permission(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, meridian_provider::ProviderError> {
        let key = request.request_id.to_string();
        let rx = self.register(&key);
        let _guard = WaiterGuard { broker: self, key };
        rx.await.map_err(|_| {
            meridian_provider::ProviderError::Runtime(
                "permission waiter closed before resolution".to_owned(),
            )
        })
    }

    fn register_user_input(&self, id: &RuntimeRequestId) -> oneshot::Receiver<Option<Answers>> {
        let (tx, rx) = oneshot::channel();
        self.inputs
            .lock()
            .expect("input broker poisoned")
            .insert(id.clone(), InputSlot { tx, response: None });
        rx
    }

    fn abandon_user_input(&self, id: &RuntimeRequestId) {
        self.clear_input(id);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    CommandRejected(#[from] CommandRejection),
    #[error("runtime worker stopped")]
    WorkerStopped,
    #[error("project is missing for thread")]
    ProjectMissing,
    #[error("project does not exist")]
    ProjectNotFound,
    #[error("“{title}” keeps the project from being deleted: {reason}")]
    ProjectThreadBlocked {
        title: String,
        reason: CommandRejection,
    },
    #[error("run is missing from projection")]
    RunMissing,
    #[error("message is missing from projection")]
    MessageMissing,
    #[error("worktree error: {0}")]
    Worktree(String),
    #[error("provider error: {0}")]
    Provider(#[from] meridian_provider::ProviderError),
    #[error("{0}")]
    CustomModel(String),
    #[error("{0}")]
    Agent(String),
    #[error("{0}")]
    Attachment(String),
    #[error("{0}")]
    WorkspaceFile(String),
    #[error("{}", .0.message)]
    Git(meridian_core::git::GitFailure),
    /// Files could not be reverted.
    #[error("{0}")]
    Revert(String),
    #[error("{0}")]
    Terminal(terminal::TerminalError),
}

pub type RuntimeResult<T> = Result<T, RuntimeError>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateProjectInput {
    pub project_id: ProjectId,
    pub title: String,
    pub workspace_root: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceBranch {
    pub cwd: String,
    pub branch: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateThreadInput {
    pub thread_id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    pub model_selection: ModelSelection,
    pub runtime_mode: RuntimeMode,
    pub interaction_mode: InteractionMode,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub worktree_isolation: bool,
    pub initial_message: Option<MessageInput>,
}

/// Thread settings to change; absent fields keep their current value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateThreadInput {
    pub thread_id: ThreadId,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub model_selection: Option<ModelSelection>,
    #[serde(default)]
    pub runtime_mode: Option<RuntimeMode>,
    #[serde(default)]
    pub interaction_mode: Option<InteractionMode>,
    #[serde(default)]
    pub worktree_isolation: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DispatchMessageInput {
    pub thread_id: ThreadId,
    pub message_id: MessageId,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AcceptedCommand {
    pub duplicate: bool,
    pub first_sequence: i64,
    pub last_sequence: i64,
}

enum RuntimeRequest {
    Submit {
        command: Box<OrchestrationCommand>,
        files: Vec<Vec<u8>>,
        reply: oneshot::Sender<RuntimeResult<AcceptedCommand>>,
    },
    LoadThread {
        thread_id: ThreadId,
        reply: oneshot::Sender<RuntimeResult<ThreadState>>,
    },
    UpsertProject {
        project: Box<Project>,
        reply: oneshot::Sender<RuntimeResult<()>>,
    },
    GetProject {
        project_id: ProjectId,
        reply: oneshot::Sender<RuntimeResult<Option<Project>>>,
    },
    ListProjects {
        reply: oneshot::Sender<RuntimeResult<Vec<Project>>>,
    },
    DeleteProject {
        project_id: ProjectId,
        reply: oneshot::Sender<RuntimeResult<project_delete::DeletedProject>>,
    },
    ListThreads {
        reply: oneshot::Sender<RuntimeResult<Vec<meridian_core::domain::Thread>>>,
    },
    EventsAfter {
        sequence: i64,
        limit: usize,
        reply: oneshot::Sender<RuntimeResult<Vec<StoredEvent>>>,
    },
}

#[derive(Clone, Default)]
struct WorkspaceEffects {
    worktrees: Option<PathBuf>,
    /// Present whenever there is a data directory, so a deleted thread's
    /// checkpoints are removed even after capture was turned off.
    checkpoints: Option<CheckpointStore>,
    capture_checkpoints: bool,
    hosting: hosting::Hosting,
}

impl WorkspaceEffects {
    fn capture(&self) -> Option<CheckpointStore> {
        self.checkpoints
            .clone()
            .filter(|_| self.capture_checkpoints)
    }

    /// The thread's worktree when Meridian created it and may remove it.
    fn managed_worktree(&self, thread_id: &ThreadId, path: Option<&str>) -> Option<PathBuf> {
        let managed = worktree::managed_path(self.worktrees.as_deref()?, thread_id);
        (path? == managed.to_string_lossy()).then_some(managed)
    }
}

struct RuntimeActor {
    store: Store,
    rx: mpsc::Receiver<RuntimeRequest>,
    notifications: broadcast::Sender<Vec<StoredEvent>>,
    permissions: PermissionBroker,
    outbox_ready: Arc<Notify>,
    capture_checkpoints: bool,
}

impl RuntimeActor {
    async fn run(mut self) {
        while let Some(request) = self.rx.recv().await {
            match request {
                RuntimeRequest::Submit {
                    command,
                    files,
                    reply,
                } => {
                    let _ = reply.send(self.handle_command(*command, files).await);
                }
                RuntimeRequest::LoadThread { thread_id, reply } => {
                    let _ = reply.send(self.store.load_thread(thread_id).await.map_err(Into::into));
                }
                RuntimeRequest::UpsertProject { project, reply } => {
                    let _ = reply.send(
                        self.store
                            .upsert_project(*project)
                            .await
                            .map_err(Into::into),
                    );
                }
                RuntimeRequest::GetProject { project_id, reply } => {
                    let _ =
                        reply.send(self.store.get_project(project_id).await.map_err(Into::into));
                }
                RuntimeRequest::ListProjects { reply } => {
                    let _ = reply.send(self.store.list_projects().await.map_err(Into::into));
                }
                RuntimeRequest::DeleteProject { project_id, reply } => {
                    let _ = reply.send(self.delete_project(project_id).await);
                }
                RuntimeRequest::ListThreads { reply } => {
                    let _ = reply.send(self.store.list_threads().await.map_err(Into::into));
                }
                RuntimeRequest::EventsAfter {
                    sequence,
                    limit,
                    reply,
                } => {
                    let _ = reply.send(
                        self.store
                            .events_after(sequence, limit)
                            .await
                            .map_err(Into::into),
                    );
                }
            }
        }
    }

    async fn handle_command(
        &mut self,
        command: OrchestrationCommand,
        files: Vec<Vec<u8>>,
    ) -> RuntimeResult<AcceptedCommand> {
        let thread_id = command.thread_id().clone();
        if let Some((message_id, text, attachments)) = command.submitted_message()
            && let Some(receipt) = self
                .store
                .submitted_message(
                    thread_id.clone(),
                    message_id.clone(),
                    text.to_owned(),
                    attachments.to_vec(),
                )
                .await?
        {
            return Ok(AcceptedCommand {
                duplicate: true,
                first_sequence: receipt.first_sequence,
                last_sequence: receipt.last_sequence,
            });
        }
        // Commands are serialized here, so a project deleted before this
        // command cannot gain a thread after it.
        if let OrchestrationCommand::ThreadCreate { project_id, .. } = &command
            && self.store.get_project(project_id.clone()).await?.is_none()
        {
            return Err(RuntimeError::ProjectNotFound);
        }
        let state = self.store.load_thread(thread_id).await?;
        let mut decision = Orchestrator::decide(&state, &command, Utc::now())?;
        if !self.capture_checkpoints {
            decision
                .effects
                .retain(|effect| !matches!(effect, EffectIntent::CaptureCheckpoint { .. }));
        }
        let wake_outbox = !decision.effects.is_empty()
            || matches!(
                command,
                OrchestrationCommand::QueueResume { .. }
                    | OrchestrationCommand::RunCancelQueued { .. }
                    | OrchestrationCommand::RunInterrupt { .. }
            );
        let staged = if let OrchestrationCommand::UserInputResolve {
            request_id,
            answers,
            ..
        } = &command
        {
            if !self.permissions.stage_input(request_id, answers.clone()) {
                return Err(CommandRejection::RuntimeRequestMissing.into());
            }
            Some(request_id.clone())
        } else {
            None
        };
        let outcome = match self
            .store
            .append_command_with_files(command, decision.clone(), files)
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                if let Some(id) = staged {
                    self.permissions.unstage_input(&id);
                }
                return Err(error.into());
            }
        };
        let accepted = AcceptedCommand {
            duplicate: outcome.duplicate,
            first_sequence: outcome.first_sequence,
            last_sequence: outcome.last_sequence,
        };

        if outcome.duplicate {
            return Ok(accepted);
        }

        if wake_outbox {
            self.outbox_ready.notify_one();
        }
        for event in &decision.events {
            if let meridian_core::orchestration::DomainEventKind::RuntimeRequestUpdated { request } =
                &event.kind
                && let Some(decision) = &request.decision
            {
                self.permissions
                    .resolve(request.id.as_str(), decision.clone());
            }
        }

        let count = decision.events.len();
        if count > 0 {
            let committed = self
                .store
                .events_after(outcome.first_sequence - 1, count)
                .await?
                .into_iter()
                .filter(|event| event.sequence <= outcome.last_sequence)
                .collect::<Vec<_>>();
            let _ = self.notifications.send(committed);
        }

        Ok(accepted)
    }
}

/// Serialized orchestration runtime. Commands are decided and committed one at
/// a time; side effects run outside the commit path and report back as new
/// commands.
#[derive(Clone)]
pub struct Runtime {
    tx: mpsc::Sender<RuntimeRequest>,
    store: Store,
    notifications: broadcast::Sender<Vec<StoredEvent>>,
    project_changes: watch::Sender<()>,
    permissions: PermissionBroker,
    providers: Arc<ProviderRegistry>,
    /// Set once, by whoever can say how an agent reaches this process.
    delegation: Arc<OnceLock<Delegation>>,
    /// Closes when the runtime is gone.
    shutdown: watch::Receiver<()>,
    custom_models: Option<Arc<custom_models::CustomModels>>,
    agents: Option<Arc<agents::Agents>>,
    attachment_slots: Arc<Semaphore>,
    terminal: TerminalService,
    retention: RetentionSweep,
    workspace_effects: WorkspaceEffects,
    _lifetime: watch::Sender<()>,
}

impl Runtime {
    pub async fn new(store: Store, providers: ProviderRegistry) -> RuntimeResult<Self> {
        Self::with_workspace_effects(store, providers, WorkspaceEffects::default(), None, None)
            .await
    }

    /// Managed worktrees and file-change checkpoints are independent. A normal
    /// turn can start without running any project filesystem or Git work.
    pub async fn with_workspace(
        store: Store,
        providers: ProviderRegistry,
        data_dir: PathBuf,
        checkpoints: bool,
    ) -> RuntimeResult<Self> {
        Self::with_workspace_and_hosting(
            store,
            providers,
            data_dir,
            checkpoints,
            hosting::Hosting::detect(),
        )
        .await
    }

    /// Like [`Runtime::with_workspace`], with the adapters that open pull
    /// requests on the repositories' hosts.
    pub async fn with_workspace_and_hosting(
        store: Store,
        providers: ProviderRegistry,
        data_dir: PathBuf,
        checkpoints: bool,
        hosting: hosting::Hosting,
    ) -> RuntimeResult<Self> {
        let agents = agents::Agents::open(data_dir.join("providers.json"), providers.clone())
            .await
            .map_err(RuntimeError::Agent)?;
        let custom_models = custom_models::CustomModels::open(
            data_dir.join("custom-models.json"),
            providers.clone(),
        )
        .await
        .map_err(RuntimeError::CustomModel)?;
        Self::with_workspace_effects(
            store,
            providers,
            WorkspaceEffects {
                worktrees: Some(data_dir.join("worktrees")),
                checkpoints: Some(CheckpointStore::new(data_dir.join("checkpoints"))),
                capture_checkpoints: checkpoints,
                hosting,
            },
            Some(Arc::new(custom_models)),
            Some(Arc::new(agents)),
        )
        .await
    }

    async fn with_workspace_effects(
        store: Store,
        providers: ProviderRegistry,
        workspace_effects: WorkspaceEffects,
        custom_models: Option<Arc<custom_models::CustomModels>>,
        agents: Option<Arc<agents::Agents>>,
    ) -> RuntimeResult<Self> {
        let (lifetime, shutdown) = watch::channel(());
        let database_lock = DatabaseLock::acquire(&store, shutdown.clone()).await?;
        let attachment_cache = Arc::new(
            AttachmentCache::new(store.attachment_cache_path()).map_err(|_| {
                RuntimeError::Attachment("Could not prepare attachment storage.".into())
            })?,
        );
        store.requeue_running_effects().await?;
        let providers = Arc::new(providers);
        let (tx, rx) = mpsc::channel(1024);
        let (notifications, _) = broadcast::channel(1024);
        let permissions = PermissionBroker::default();
        let delegation = Arc::new(OnceLock::new());
        let outbox_ready = Arc::new(Notify::new());
        let actor = RuntimeActor {
            store: store.clone(),
            rx,
            notifications: notifications.clone(),
            permissions: permissions.clone(),
            outbox_ready: outbox_ready.clone(),
            capture_checkpoints: workspace_effects.capture_checkpoints,
        };
        tokio::spawn(actor.run());

        let terminal = TerminalService::default();
        let retention = RetentionSweep {
            store: store.clone(),
            tx: tx.clone(),
            workspace_effects: workspace_effects.clone(),
            terminal: terminal.clone(),
        };
        tokio::spawn(retention.clone().run(shutdown.clone()));
        let effects = workspace_effects.clone();
        let worker = OutboxWorker {
            store: store.clone(),
            providers: providers.clone(),
            tx: tx.clone(),
            permissions: permissions.clone(),
            workspace_effects,
            attachment_cache,
            delegation: delegation.clone(),
            ready: outbox_ready.clone(),
            _database_lock: database_lock,
        };
        let shutdown_watch = shutdown.clone();
        tokio::spawn(worker.run(shutdown));
        outbox_ready.notify_one();

        Ok(Self {
            tx,
            store,
            notifications,
            project_changes: watch::channel(()).0,
            permissions,
            providers,
            delegation,
            shutdown: shutdown_watch,
            custom_models,
            agents,
            attachment_slots: Arc::new(Semaphore::new(2)),
            terminal,
            retention,
            workspace_effects: effects,
            _lifetime: lifetime,
        })
    }

    /// Lets ACP agents run sub-agents through Meridian. `relay` is what they
    /// start to reach it. Turns that are already running are left as they are.
    pub async fn enable_delegation(&self, relay: RelayCommand) -> std::io::Result<()> {
        let providers = self.providers.clone();
        let delegation = Delegation::start(providers, relay, self.shutdown.clone()).await?;
        // The first call decides; a second would orphan the running turns.
        let _ = self.delegation.set(delegation);
        Ok(())
    }

    pub async fn add_custom_model(
        &self,
        input: custom_models::CustomModelInput,
    ) -> RuntimeResult<String> {
        self.custom_models()?
            .add(input)
            .await
            .map_err(RuntimeError::CustomModel)
    }

    pub async fn test_custom_model(
        &self,
        input: custom_models::CustomModelEdit,
    ) -> RuntimeResult<()> {
        self.custom_models()?
            .test_connection(input)
            .await
            .map_err(RuntimeError::CustomModel)
    }

    pub async fn list_custom_models(&self) -> RuntimeResult<Vec<custom_models::SavedCustomModel>> {
        Ok(self.custom_models()?.list().await)
    }

    pub async fn update_custom_model(
        &self,
        input: custom_models::CustomModelEdit,
    ) -> RuntimeResult<String> {
        self.custom_models()?
            .update(input)
            .await
            .map_err(RuntimeError::CustomModel)
    }

    fn custom_models(&self) -> RuntimeResult<&custom_models::CustomModels> {
        self.custom_models.as_deref().ok_or_else(|| {
            RuntimeError::CustomModel("Custom models are unavailable on this server.".into())
        })
    }

    pub async fn protect_launch_agents(
        &self,
        launches: Vec<meridian_provider::agents::LaunchAgent>,
    ) {
        if let Some(agents) = &self.agents {
            agents.protect(launches).await;
        }
    }

    pub async fn list_agents(&self) -> RuntimeResult<meridian_provider::agents::AgentInventory> {
        Ok(self.agents()?.list().await)
    }

    pub async fn reload_agents(&self) -> RuntimeResult<meridian_provider::agents::AgentInventory> {
        self.agents()?.reload().await.map_err(RuntimeError::Agent)
    }

    pub async fn save_agent(
        &self,
        draft: meridian_provider::agents::AgentDraft,
    ) -> RuntimeResult<meridian_provider::agents::AgentInventory> {
        self.agents()?
            .save(draft)
            .await
            .map_err(RuntimeError::Agent)
    }

    pub async fn set_agent_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> RuntimeResult<meridian_provider::agents::AgentInventory> {
        self.agents()?
            .set_enabled(id, enabled)
            .await
            .map_err(RuntimeError::Agent)
    }

    pub async fn remove_agent(
        &self,
        id: &str,
    ) -> RuntimeResult<meridian_provider::agents::AgentInventory> {
        self.agents()?.remove(id).await.map_err(RuntimeError::Agent)
    }

    pub fn probe_agent(
        &self,
        input: &meridian_provider::agents::AgentProbeInput,
    ) -> RuntimeResult<meridian_provider::agents::AgentProbe> {
        self.agents()?.probe(input).map_err(RuntimeError::Agent)
    }

    fn agents(&self) -> RuntimeResult<&agents::Agents> {
        self.agents.as_deref().ok_or_else(|| {
            RuntimeError::Agent("Agent management is unavailable on this server.".into())
        })
    }

    pub fn providers(&self) -> Vec<ProviderDescriptor> {
        self.providers.descriptors()
    }

    pub async fn provider_models(
        &self,
        instance_id: &str,
        cwd: &str,
        model: Option<&str>,
    ) -> RuntimeResult<Vec<ModelOption>> {
        let provider = self.providers.get(instance_id)?;
        Ok(match model {
            Some(model) => provider.models_for_selection(cwd, model).await?,
            None => provider.list_models(cwd).await?,
        })
    }

    /// Instance ids of providers whose descriptor or model catalog changed.
    pub fn subscribe_provider_changes(&self) -> broadcast::Receiver<String> {
        self.providers.subscribe_changes()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<Vec<StoredEvent>> {
        self.notifications.subscribe()
    }

    pub async fn submit(&self, command: OrchestrationCommand) -> RuntimeResult<AcceptedCommand> {
        self.submit_files(command, vec![]).await
    }

    async fn submit_files(
        &self,
        command: OrchestrationCommand,
        files: Vec<Vec<u8>>,
    ) -> RuntimeResult<AcceptedCommand> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::Submit {
                command: Box::new(command),
                files,
                reply,
            })
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
        rx.await.map_err(|_| RuntimeError::WorkerStopped)?
    }

    async fn submit_uploads(
        &self,
        mut command: OrchestrationCommand,
        uploads: Vec<AttachmentUpload>,
    ) -> RuntimeResult<AcceptedCommand> {
        if uploads.is_empty() {
            return self.submit(command).await;
        }
        let metadata = match &mut command {
            OrchestrationCommand::ThreadCreate {
                initial_message: Some(input),
                ..
            } => &mut input.attachments,
            OrchestrationCommand::MessageDispatch { attachments, .. }
            | OrchestrationCommand::MessageSteer { attachments, .. } => attachments,
            _ => {
                return Err(RuntimeError::Attachment(
                    "Attachments require a message.".into(),
                ));
            }
        };
        let permit = self
            .attachment_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                RuntimeError::Attachment(
                    "The host is busy processing attachments. Try again.".into(),
                )
            })?;
        let (decoded, _permit) =
            tokio::task::spawn_blocking(move || (attachments::decode(uploads), permit))
                .await
                .map_err(|_| RuntimeError::Attachment("Could not process attachments.".into()))?;
        let (attachments, data) = decoded.map_err(RuntimeError::Attachment)?;
        *metadata = attachments;
        self.submit_files(command, data).await
    }

    pub async fn load_thread(&self, thread_id: ThreadId) -> RuntimeResult<ThreadState> {
        let (reply, answer) = oneshot::channel();
        self.ask(RuntimeRequest::LoadThread { thread_id, reply }, answer)
            .await
    }

    /// Hands `request` to the runtime actor and waits for its `answer`.
    async fn ask<T>(
        &self,
        request: RuntimeRequest,
        answer: oneshot::Receiver<RuntimeResult<T>>,
    ) -> RuntimeResult<T> {
        self.tx
            .send(request)
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
        answer.await.map_err(|_| RuntimeError::WorkerStopped)?
    }

    pub(crate) async fn read_attachment(
        &self,
        message_id: MessageId,
        index: usize,
    ) -> RuntimeResult<Option<Vec<u8>>> {
        if index >= attachments::MAX_FILES {
            return Ok(None);
        }
        let _permit = self.attachment_slots.try_acquire().map_err(|_| {
            RuntimeError::Attachment("The host is busy processing attachments. Try again.".into())
        })?;
        Ok(self.store.find_attachment_bytes(message_id, index).await?)
    }

    pub(crate) async fn workspace_branch(
        &self,
        project_id: ProjectId,
        thread_id: Option<ThreadId>,
    ) -> RuntimeResult<Option<WorkspaceBranch>> {
        let Some(project) = self.store.get_project(project_id).await? else {
            return Ok(None);
        };
        let worktree = match thread_id {
            Some(thread_id) => {
                let Some(thread) = self.store.get_thread(thread_id).await? else {
                    return Ok(None);
                };
                if thread.project_id != project.id {
                    return Ok(None);
                }
                thread.worktree_path
            }
            None => None,
        };
        let cwd = worktree.unwrap_or(project.workspace_root);
        Ok(worktree::current_branch(&cwd)
            .await
            .map(|branch| WorkspaceBranch { cwd, branch }))
    }

    pub async fn list_threads(&self) -> RuntimeResult<Vec<meridian_core::domain::Thread>> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::ListThreads { reply })
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
        rx.await.map_err(|_| RuntimeError::WorkerStopped)?
    }

    pub async fn events_after(
        &self,
        sequence: i64,
        limit: usize,
    ) -> RuntimeResult<Vec<StoredEvent>> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::EventsAfter {
                sequence,
                limit,
                reply,
            })
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
        rx.await.map_err(|_| RuntimeError::WorkerStopped)?
    }

    pub async fn create_thread(&self, input: CreateThreadInput) -> RuntimeResult<AcceptedCommand> {
        self.create_thread_with_attachments(input, vec![]).await
    }

    pub async fn create_thread_with_attachments(
        &self,
        input: CreateThreadInput,
        uploads: Vec<AttachmentUpload>,
    ) -> RuntimeResult<AcceptedCommand> {
        if input
            .initial_message
            .as_ref()
            .is_some_and(|message| !message.attachments.is_empty())
        {
            return Err(RuntimeError::Attachment(
                "Send attachment bytes, not attachment metadata.".into(),
            ));
        }
        self.submit_uploads(
            OrchestrationCommand::ThreadCreate {
                command_id: CommandId::new(),
                thread_id: input.thread_id,
                project_id: input.project_id,
                title: input.title,
                model_selection: input.model_selection,
                runtime_mode: input.runtime_mode,
                interaction_mode: input.interaction_mode,
                branch: input.branch,
                worktree_path: input.worktree_path,
                worktree_isolation: input.worktree_isolation,
                initial_message: input.initial_message,
            },
            uploads,
        )
        .await
    }

    pub async fn update_thread(&self, input: UpdateThreadInput) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::ThreadUpdate {
            command_id: CommandId::new(),
            thread_id: input.thread_id,
            title: input.title,
            model_selection: input.model_selection,
            runtime_mode: input.runtime_mode,
            interaction_mode: input.interaction_mode,
            worktree_isolation: input.worktree_isolation,
            branch: None,
            worktree_path: None,
        })
        .await
    }

    pub async fn set_thread_archived(
        &self,
        thread_id: ThreadId,
        archived: bool,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id,
            archived,
        })
        .await
    }

    /// Permanently deletes an archived thread. Its managed worktree is removed
    /// with any uncommitted changes; the thread's branch stays.
    pub async fn delete_thread(&self, thread_id: ThreadId) -> RuntimeResult<AcceptedCommand> {
        let accepted = self
            .submit(OrchestrationCommand::ThreadDelete {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                archived_before: None,
            })
            .await?;
        self.terminal.close(&thread_id);
        Ok(accepted)
    }

    /// Deletes threads archived longer than [`meridian_core::domain::Thread::ARCHIVE_RETENTION`] before
    /// `now` and returns how many were deleted. The host runs this hourly.
    pub async fn delete_expired_archives(&self, now: DateTime<Utc>) -> RuntimeResult<usize> {
        self.retention.sweep(now).await
    }

    pub async fn dispatch_message(
        &self,
        input: DispatchMessageInput,
    ) -> RuntimeResult<AcceptedCommand> {
        self.dispatch_message_with_attachments(input, None, vec![])
            .await
    }

    pub async fn dispatch_message_with_attachments(
        &self,
        input: DispatchMessageInput,
        target_run_id: Option<RunId>,
        uploads: Vec<AttachmentUpload>,
    ) -> RuntimeResult<AcceptedCommand> {
        let command = if let Some(target_run_id) = target_run_id {
            OrchestrationCommand::MessageSteer {
                command_id: CommandId::new(),
                thread_id: input.thread_id,
                message_id: input.message_id,
                text: input.text,
                attachments: vec![],
                target_run_id,
            }
        } else {
            OrchestrationCommand::MessageDispatch {
                command_id: CommandId::new(),
                thread_id: input.thread_id,
                message_id: input.message_id,
                text: input.text,
                attachments: vec![],
                output_schema: None,
            }
        };
        self.submit_uploads(command, uploads).await
    }

    pub async fn steer_message(
        &self,
        input: DispatchMessageInput,
        target_run_id: RunId,
    ) -> RuntimeResult<AcceptedCommand> {
        self.dispatch_message_with_attachments(input, Some(target_run_id), vec![])
            .await
    }

    pub async fn resolve_permission(
        &self,
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        decision: PermissionDecision,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::PermissionResolve {
            command_id: CommandId::new(),
            thread_id,
            request_id,
            decision,
        })
        .await
    }

    pub async fn resolve_user_input(
        &self,
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        answers: Option<Answers>,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::UserInputResolve {
            command_id: CommandId::new(),
            thread_id,
            request_id,
            answers,
        })
        .await
    }

    pub async fn interrupt_run(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::RunInterrupt {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            reason: Some("user requested interruption".to_owned()),
        })
        .await
    }

    pub async fn cancel_queued_run(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::RunCancelQueued {
            command_id: CommandId::new(),
            thread_id,
            run_id,
        })
        .await
    }

    pub async fn resume_queue(&self, thread_id: ThreadId) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::QueueResume {
            command_id: CommandId::new(),
            thread_id,
        })
        .await
    }

    pub async fn steer_queued_run(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
        target_run_id: RunId,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::RunSteerQueued {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            target_run_id,
        })
        .await
    }

    /// Replaces the text of a follow-up that is still waiting in the queue.
    pub async fn edit_queued_run(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
        text: String,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::RunEditQueued {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            text,
        })
        .await
    }

    pub fn terminal_events(&self) -> broadcast::Receiver<terminal::TerminalEvent> {
        self.terminal.subscribe()
    }

    pub async fn open_terminal(
        &self,
        input: terminal::TerminalOpenInput,
    ) -> RuntimeResult<terminal::TerminalSnapshot> {
        let Some(thread) = self.store.get_thread(input.thread_id.clone()).await? else {
            return Err(RuntimeError::Terminal(
                terminal::TerminalError::SessionMissing,
            ));
        };
        let Some(project) = self.store.get_project(thread.project_id.clone()).await? else {
            return Err(RuntimeError::ProjectMissing);
        };
        let cwd = thread.worktree_path.unwrap_or(project.workspace_root);
        if !std::path::Path::new(&cwd).is_dir() {
            return Err(RuntimeError::Terminal(terminal::TerminalError::SpawnFailed));
        }
        self.terminal
            .open(input.thread_id, input.rows, input.cols, &cwd)
            .map_err(RuntimeError::Terminal)
    }

    pub fn terminal_input(&self, input: terminal::TerminalInput) -> RuntimeResult<()> {
        self.terminal.input(&input).map_err(RuntimeError::Terminal)
    }

    pub fn resize_terminal(&self, input: terminal::TerminalResizeInput) -> RuntimeResult<()> {
        self.terminal.resize(&input).map_err(RuntimeError::Terminal)
    }

    pub fn close_terminal(&self, thread_id: ThreadId) {
        self.terminal.close(&thread_id);
    }

    pub fn permission_broker(&self) -> &PermissionBroker {
        &self.permissions
    }
}

async fn submit_command(
    tx: mpsc::Sender<RuntimeRequest>,
    command: OrchestrationCommand,
) -> RuntimeResult<()> {
    submit_accepted(tx, command).await.map(drop)
}

async fn submit_accepted(
    tx: mpsc::Sender<RuntimeRequest>,
    command: OrchestrationCommand,
) -> RuntimeResult<AcceptedCommand> {
    let (reply, rx) = oneshot::channel();
    tx.send(RuntimeRequest::Submit {
        command: Box::new(command),
        files: vec![],
        reply,
    })
    .await
    .map_err(|_| RuntimeError::WorkerStopped)?;
    rx.await.map_err(|_| RuntimeError::WorkerStopped)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broker_keeps_a_decision_that_arrives_before_the_waiter() {
        let broker = PermissionBroker::default();
        broker.resolve("req_early", PermissionDecision::Decline);
        let mut rx = broker.register("req_early");
        assert_eq!(rx.try_recv().unwrap(), PermissionDecision::Decline);
        assert_eq!(broker.pending_count(), 0);
    }

    #[test]
    fn abandoned_waiters_are_removed() {
        let broker = PermissionBroker::default();
        let rx = broker.register("req_gone");
        drop(rx);
        broker.abandon("req_gone");
        assert_eq!(broker.pending_count(), 0);
    }
}
