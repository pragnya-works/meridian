//! Orchestration runtime and client-facing server services.

pub mod agents;
pub mod attachments;
pub mod checkpoint;
pub mod custom_models;
mod database_lock;
pub mod git;
pub mod hosting;
mod source_control;
pub mod terminal;
pub mod transport;
pub mod workspace_files;
pub mod worktree;

use async_trait::async_trait;
use attachments::{AttachmentCache, AttachmentUpload};
use checkpoint::CheckpointStore;
use chrono::{DateTime, Utc};
use database_lock::DatabaseLock;
use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, Project, RunStatus, RuntimeMode, Thread,
    ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{
    CheckpointCapture, CommandRejection, EffectIntent, MessageInput, OrchestrationCommand,
    Orchestrator, SteerOutcome, TerminalRunStatus,
};
use meridian_core::title::{title_context, title_generation_due, title_prompt};
use meridian_core::user_input::{Answers, InputStatus};
use meridian_provider::{
    IsolatedPrompt, ModelOption, OutputLimit, PermissionHandler, PermissionRequest,
    ProviderDescriptor, ProviderEvent, ProviderRegistry, ProviderTurnRequest, SteerDelivery,
};
use meridian_store::{OutboxEffect, Store, StoreError, StoredEvent};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use terminal::TerminalService;
use tokio::sync::{Notify, Semaphore, broadcast, mpsc, oneshot, watch};
use worktree::PreparedWorktree;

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
    #[error("{0}")]
    Terminal(terminal::TerminalError),
}

pub type RuntimeResult<T> = Result<T, RuntimeError>;

/// Title generation starts coding agents outside their normal turn path.
/// Keep the host-wide concurrency tiny; the jobs are rare and asynchronous.
static TITLE_GENERATION_SLOTS: Semaphore = Semaphore::const_new(2);
const TITLE_PROVIDER_TIMEOUT: Duration = Duration::from_secs(30);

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
    permissions: PermissionBroker,
    providers: Arc<ProviderRegistry>,
    custom_models: Option<Arc<custom_models::CustomModels>>,
    agents: Option<Arc<agents::Agents>>,
    attachment_slots: Arc<Semaphore>,
    terminal: TerminalService,
    retention: RetentionSweep,
    hosting: hosting::Hosting,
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
        let hosting = workspace_effects.hosting.clone();
        let worker = OutboxWorker {
            store: store.clone(),
            providers: providers.clone(),
            tx: tx.clone(),
            permissions: permissions.clone(),
            workspace_effects,
            attachment_cache,
            ready: outbox_ready.clone(),
            _database_lock: database_lock,
        };
        tokio::spawn(worker.run(shutdown));
        outbox_ready.notify_one();

        Ok(Self {
            tx,
            store,
            notifications,
            permissions,
            providers,
            custom_models,
            agents,
            attachment_slots: Arc::new(Semaphore::new(2)),
            terminal,
            retention,
            hosting,
            _lifetime: lifetime,
        })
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
        input: custom_models::CustomModelInput,
    ) -> RuntimeResult<()> {
        self.custom_models()?
            .test_connection(input)
            .await
            .map_err(RuntimeError::CustomModel)
    }

    pub async fn list_custom_models(&self) -> RuntimeResult<Vec<custom_models::SavedCustomModel>> {
        Ok(self.custom_models()?.list().await)
    }

    pub async fn update_custom_reasoning(
        &self,
        input: custom_models::UpdateCustomReasoning,
    ) -> RuntimeResult<String> {
        self.custom_models()?
            .update_reasoning(input)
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
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::LoadThread { thread_id, reply })
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
        rx.await.map_err(|_| RuntimeError::WorkerStopped)?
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

    pub async fn create_project(&self, input: CreateProjectInput) -> RuntimeResult<ProjectId> {
        let now = Utc::now();
        let project_id = input.project_id.clone();
        let project = Project {
            id: input.project_id,
            title: input.title,
            workspace_root: input.workspace_root,
            created_at: now,
            updated_at: now,
            archived_at: None,
        };
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::UpsertProject {
                project: Box::new(project),
                reply,
            })
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
        rx.await.map_err(|_| RuntimeError::WorkerStopped)??;
        Ok(project_id)
    }

    pub async fn get_project(&self, project_id: ProjectId) -> RuntimeResult<Option<Project>> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::GetProject { project_id, reply })
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
        rx.await.map_err(|_| RuntimeError::WorkerStopped)?
    }

    pub async fn list_projects(&self) -> RuntimeResult<Vec<Project>> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::ListProjects { reply })
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
        rx.await.map_err(|_| RuntimeError::WorkerStopped)?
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

    /// Deletes threads archived longer than [`Thread::ARCHIVE_RETENTION`] before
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

const RETENTION_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);
const RETENTION_PAGE: usize = 64;

/// Deletes archived threads once their retention ends, through the same
/// command path as a manual delete.
#[derive(Clone)]
struct RetentionSweep {
    store: Store,
    tx: mpsc::Sender<RuntimeRequest>,
    workspace_effects: WorkspaceEffects,
    terminal: TerminalService,
}

impl RetentionSweep {
    async fn run(self, mut shutdown: watch::Receiver<()>) {
        let mut ticks = tokio::time::interval(RETENTION_SWEEP_INTERVAL);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                _ = shutdown.changed() => return,
                _ = ticks.tick() => {}
            }
            match self.sweep(Utc::now()).await {
                Ok(0) => {}
                Ok(deleted) => tracing::info!(deleted, "deleted expired archived threads"),
                Err(error) => tracing::warn!(%error, "failed to delete expired archived threads"),
            }
        }
    }

    async fn sweep(&self, now: DateTime<Utc>) -> RuntimeResult<usize> {
        let cutoff = now - Thread::ARCHIVE_RETENTION;
        let mut deleted = 0;
        let mut after = None;
        loop {
            let page = self
                .store
                .archived_before(cutoff, after.take(), RETENTION_PAGE)
                .await?;
            let Some(last) = page.last() else {
                return Ok(deleted);
            };
            after = last.archived_at.map(|at| (at, last.id.clone()));
            for thread in page {
                // Deleting would discard uncommitted work; the user decides.
                if self.has_unsaved_worktree(&thread).await {
                    continue;
                }
                match submit_accepted(
                    self.tx.clone(),
                    OrchestrationCommand::ThreadDelete {
                        command_id: CommandId::new(),
                        thread_id: thread.id.clone(),
                        archived_before: Some(cutoff),
                    },
                )
                .await
                {
                    Ok(accepted) if accepted.last_sequence > 0 => {
                        self.terminal.close(&thread.id);
                        deleted += 1;
                    }
                    Ok(_) => {}
                    // Deleted or reopened by the user since the page was read.
                    Err(RuntimeError::CommandRejected(
                        CommandRejection::ThreadMissing | CommandRejection::ThreadBusy,
                    )) => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }

    async fn has_unsaved_worktree(&self, thread: &Thread) -> bool {
        let Some(path) = self
            .workspace_effects
            .managed_worktree(&thread.id, thread.worktree_path.as_deref())
        else {
            return false;
        };
        tokio::task::spawn_blocking(move || worktree::has_unsaved_work(&path))
            .await
            .unwrap_or(true)
    }
}

#[derive(Clone)]
struct OutboxWorker {
    store: Store,
    providers: Arc<ProviderRegistry>,
    tx: mpsc::Sender<RuntimeRequest>,
    permissions: PermissionBroker,
    workspace_effects: WorkspaceEffects,
    attachment_cache: Arc<AttachmentCache>,
    ready: Arc<Notify>,
    _database_lock: Arc<DatabaseLock>,
}

impl OutboxWorker {
    async fn run(self, mut shutdown: watch::Receiver<()>) {
        loop {
            tokio::select! {
                biased;
                _ = shutdown.changed() => return,
                _ = self.ready.notified() => {}
            }
            loop {
                let effects = match self.store.claim_effects(64).await {
                    Ok(effects) => effects,
                    Err(error) => {
                        tracing::warn!(%error, "failed to claim outbox effects");
                        break;
                    }
                };
                if effects.is_empty() {
                    break;
                }
                for effect in effects {
                    tokio::spawn(self.clone().execute(effect));
                }
            }
        }
    }

    async fn execute(self, effect: OutboxEffect) {
        let deleted_thread = matches!(effect.intent, EffectIntent::DeleteThreadFiles { .. })
            .then(|| effect.thread_id.clone());
        let failed_turn = match &effect.intent {
            EffectIntent::StartProviderTurn {
                thread_id, run_id, ..
            } => Some((thread_id.clone(), run_id.clone())),
            _ => None,
        };
        let result = execute_effect(
            effect.intent,
            self.store.clone(),
            self.providers.clone(),
            self.tx.clone(),
            self.permissions.clone(),
            self.workspace_effects.clone(),
            self.attachment_cache.clone(),
        )
        .await;
        // A commit was accepted after this turn was claimed but before it
        // left the queue. The turn goes back unrun, and the claim rules
        // hold it until the commit settles; that effect's completion wakes
        // the worker again.
        if failed_turn.is_some()
            && matches!(
                result,
                Err(RuntimeError::CommandRejected(
                    CommandRejection::GitOperationInFlight
                ))
            )
        {
            if let Err(store_error) = self.store.release_effect(effect.effect_id).await {
                tracing::warn!(%store_error, "failed to return a held turn to the outbox");
            }
            self.ready.notify_one();
            return;
        }
        let error = result.as_ref().err().map(ToString::to_string);
        if let Some(error_message) = &error
            && let Some((thread_id, run_id)) = failed_turn
            && let Err(settle_error) = submit_command(
                self.tx.clone(),
                OrchestrationCommand::ProviderTurnFinished {
                    command_id: CommandId::new(),
                    thread_id,
                    run_id,
                    status: TerminalRunStatus::Failed,
                    error: Some(error_message.clone()),
                },
            )
            .await
            && !matches!(
                settle_error,
                RuntimeError::CommandRejected(CommandRejection::RunAlreadyTerminal)
            )
        {
            tracing::warn!(error = %settle_error, "failed to settle provider turn");
            return;
        }
        if let Some(error) = error.as_deref().filter(|_| deleted_thread.is_some()) {
            tracing::warn!(%error, "failed to remove a deleted thread's files");
        }
        if let Err(store_error) = self.store.complete_effect(effect.effect_id, error).await {
            tracing::warn!(%store_error, "failed to complete outbox effect");
        }
        // File cleanup is the deleted thread's last effect and is not retried,
        // so the outbox keeps nothing for the thread once it ran.
        if let Some(thread_id) = deleted_thread
            && let Err(store_error) = self.store.forget_finished_effects(thread_id).await
        {
            tracing::warn!(%store_error, "failed to forget a deleted thread's effects");
        }
        self.ready.notify_one();
    }
}

/// Removes what a deleted thread left on the host. Every step runs even when
/// an earlier one fails; the errors are reported together.
fn delete_thread_files(
    workspace_effects: &WorkspaceEffects,
    attachment_cache: &AttachmentCache,
    thread_id: &ThreadId,
    project_id: &ProjectId,
    worktree_path: Option<&str>,
    attachment_message_ids: &[MessageId],
) -> Result<(), String> {
    let mut failures = vec![];
    if let Some(path) = workspace_effects.managed_worktree(thread_id, worktree_path)
        && let Err(error) = worktree::remove(&path)
    {
        failures.push(format!("worktree: {error}"));
    }
    if let Some(checkpoints) = &workspace_effects.checkpoints
        && let Err(error) = checkpoints.delete_thread(project_id, thread_id)
    {
        failures.push(format!("checkpoints: {error}"));
    }
    if let Err(error) = attachment_cache.forget(attachment_message_ids) {
        failures.push(format!("attachment copies: {error}"));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "could not remove every file of deleted thread {thread_id}: {}",
            failures.join("; ")
        ))
    }
}

async fn submit_checkpoint(
    tx: mpsc::Sender<RuntimeRequest>,
    thread_id: ThreadId,
    run_id: RunId,
    capture: CheckpointCapture,
) -> RuntimeResult<()> {
    let (reply, rx) = oneshot::channel();
    tx.send(RuntimeRequest::Submit {
        command: Box::new(OrchestrationCommand::CheckpointCaptured {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            capture,
        }),
        files: vec![],
        reply,
    })
    .await
    .map_err(|_| RuntimeError::WorkerStopped)?;
    rx.await.map_err(|_| RuntimeError::WorkerStopped)??;
    Ok(())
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

async fn execute_effect(
    effect: EffectIntent,
    store: Store,
    providers: Arc<ProviderRegistry>,
    tx: mpsc::Sender<RuntimeRequest>,
    permissions: PermissionBroker,
    workspace_effects: WorkspaceEffects,
    attachment_cache: Arc<AttachmentCache>,
) -> RuntimeResult<()> {
    match effect {
        EffectIntent::OpenProviderSession { .. } => Ok(()),
        EffectIntent::DeliverUserInput {
            thread_id,
            run_id,
            request_id,
        } => {
            let state = store.load_thread(thread_id.clone()).await?;
            if !state.runtime_requests.iter().any(|request| {
                request.id == request_id
                    && request.run_id.as_ref() == Some(&run_id)
                    && request.input_status == Some(InputStatus::Sending)
            }) {
                return Ok(());
            }
            if permissions.deliver_input(&request_id) {
                return Ok(());
            }
            // A restarted host has the intent and status, but not the private answer.
            submit_command(
                tx,
                OrchestrationCommand::ProviderUserInputClosed {
                    command_id: CommandId::new(),
                    thread_id,
                    request_id,
                    status: InputStatus::Unconfirmed,
                },
            )
            .await
        }
        EffectIntent::CaptureCheckpoint { thread_id, run_id } => {
            let Some(checkpoints) = workspace_effects.capture() else {
                return Ok(());
            };
            // A thread deleted since the turn ended has nothing to record.
            let Some(thread) = store.load_thread(thread_id.clone()).await?.thread else {
                return Ok(());
            };
            let project = store
                .get_project(thread.project_id.clone())
                .await?
                .ok_or(RuntimeError::ProjectMissing)?;
            let capture_run_id = run_id.clone();
            let capture = tokio::task::spawn_blocking(move || {
                checkpoints.capture(
                    &thread.project_id,
                    thread
                        .worktree_path
                        .as_deref()
                        .unwrap_or(&project.workspace_root),
                    &thread_id,
                    &capture_run_id,
                )
            })
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
            submit_checkpoint(tx, thread.id, run_id, capture).await
        }
        EffectIntent::GenerateThreadTitle {
            thread_id,
            revision,
        } => execute_title_generation(thread_id, revision, store, providers, tx).await,
        EffectIntent::CloseProviderSession {
            thread_id,
            provider_instance_id,
        } => {
            // The registered driver is the one a new turn would use. A turn
            // that already started keeps its own driver through the turn
            // lease, including after that driver was removed or replaced.
            // Closing only the registered one would leave the old child up.
            let mut drivers = match providers.get(&provider_instance_id) {
                Ok(provider) => vec![provider],
                Err(meridian_provider::ProviderError::NotRegistered(_)) => Vec::new(),
                Err(error) => return Err(error.into()),
            };
            for leased in providers.leased_drivers(&provider_instance_id) {
                if !drivers.iter().any(|driver| Arc::ptr_eq(driver, &leased)) {
                    drivers.push(leased);
                }
            }
            for driver in drivers {
                driver.close_thread(thread_id.clone()).await?;
            }
            Ok(())
        }
        EffectIntent::DeleteThreadFiles {
            thread_id,
            project_id,
            worktree_path,
            attachment_message_ids,
        } => tokio::task::spawn_blocking(move || {
            delete_thread_files(
                &workspace_effects,
                &attachment_cache,
                &thread_id,
                &project_id,
                worktree_path.as_deref(),
                &attachment_message_ids,
            )
        })
        .await
        .map_err(|_| RuntimeError::WorkerStopped)?
        .map_err(RuntimeError::Worktree),
        EffectIntent::RunGitOperation {
            thread_id,
            operation_id,
        } => {
            source_control::execute_git_operation(
                thread_id,
                operation_id,
                store,
                tx,
                &workspace_effects.hosting,
            )
            .await
        }
        EffectIntent::InterruptProviderTurn { thread_id, run_id } => {
            let state = store.load_thread(thread_id.clone()).await?;
            if !state
                .runs
                .iter()
                .any(|run| run.id == run_id && run.status == RunStatus::Interrupting)
            {
                return Ok(());
            }
            let thread = state.thread.ok_or(RuntimeError::ProjectMissing)?;
            let provider = match providers
                .driver_for_turn(&run_id, &thread.model_selection.provider_instance_id)
            {
                Ok(provider) => provider,
                // Nothing has this turn. A start that has not bound a driver
                // yet observes Interrupting and finishes the run itself.
                // Failing the effect here would leave it failed forever.
                Err(meridian_provider::ProviderError::NotRegistered(_)) => return Ok(()),
                Err(error) => return Err(error.into()),
            };
            provider.interrupt_turn(thread_id, run_id).await?;
            Ok(())
        }
        EffectIntent::SteerProviderTurn {
            thread_id,
            run_id,
            target_run_id,
            message_id,
        } => {
            let state = store.load_thread(thread_id.clone()).await?;
            let run = state
                .runs
                .iter()
                .find(|run| run.id == run_id)
                .ok_or(RuntimeError::RunMissing)?;
            if run.status.is_terminal() {
                return Ok(());
            }
            let outcome = if run.status == RunStatus::Steering {
                SteerOutcome::Failed(
                    "Meridian restarted before confirming that the agent received this message."
                        .into(),
                )
            } else {
                let thread = state.thread.ok_or(RuntimeError::ProjectMissing)?;
                let message = state
                    .messages
                    .iter()
                    .find(|message| message.id == message_id)
                    .ok_or(RuntimeError::MessageMissing)?;
                let provider = match providers
                    .driver_for_turn(&target_run_id, &thread.model_selection.provider_instance_id)
                {
                    Ok(provider) => provider,
                    Err(meridian_provider::ProviderError::NotRegistered(_)) => {
                        return submit_command(
                            tx,
                            OrchestrationCommand::ProviderSteerSettled {
                                command_id: CommandId::new(),
                                thread_id,
                                run_id,
                                target_run_id,
                                outcome: SteerOutcome::Failed(
                                    "The agent is no longer running this turn.".into(),
                                ),
                            },
                        )
                        .await;
                    }
                    Err(error) => return Err(error.into()),
                };
                if !provider.descriptor().capabilities.steer {
                    return Ok(());
                }
                // Edits change text only, so the attachments read here stay valid.
                let attachments = attachment_cache.materialize(&store, message).await;
                // If nothing could be sent, let the regular queue retry preparation.
                let Ok(attachments) = attachments else {
                    return Ok(());
                };
                match submit_command(
                    tx.clone(),
                    OrchestrationCommand::ProviderSteerStarted {
                        command_id: CommandId::new(),
                        thread_id: thread_id.clone(),
                        run_id: run_id.clone(),
                        target_run_id: target_run_id.clone(),
                    },
                )
                .await
                {
                    Err(RuntimeError::CommandRejected(
                        CommandRejection::RunNotQueued | CommandRejection::RunNotSteerable,
                    )) => return Ok(()),
                    result => result?,
                }
                // The run left the queue when steering started; any edit
                // committed before that point is the text the agent gets.
                let message = store
                    .load_thread(thread_id.clone())
                    .await?
                    .messages
                    .into_iter()
                    .find(|message| message.id == message_id)
                    .ok_or(RuntimeError::MessageMissing)?;
                match provider
                    .steer_turn(&thread_id, &target_run_id, &message, &attachments)
                    .await
                {
                    Ok(SteerDelivery::Accepted) => SteerOutcome::Delivered,
                    Ok(SteerDelivery::Unavailable) => SteerOutcome::Queue,
                    Err(error) => SteerOutcome::Failed(error.to_string()),
                }
            };
            submit_command(
                tx,
                OrchestrationCommand::ProviderSteerSettled {
                    command_id: CommandId::new(),
                    thread_id,
                    run_id,
                    target_run_id,
                    outcome,
                },
            )
            .await
        }
        EffectIntent::StartProviderTurn {
            thread_id,
            run_id,
            message_id,
        } => {
            let state = store.load_thread(thread_id.clone()).await?;
            let mut run = state
                .runs
                .iter()
                .find(|run| run.id == run_id)
                .cloned()
                .ok_or(RuntimeError::RunMissing)?;
            if run.status.is_terminal() {
                return Ok(());
            }
            // A reclaimed job may have already sent the prompt before the process
            // stopped. Resume the queue without replaying that provider operation.
            if run.status != RunStatus::Queued {
                return submit_command(
                    tx,
                    OrchestrationCommand::ProviderTurnFinished {
                        command_id: CommandId::new(),
                        thread_id,
                        run_id,
                        status: TerminalRunStatus::Interrupted,
                        error: Some("Meridian stopped before the turn finished.".to_owned()),
                    },
                )
                .await;
            }
            match submit_command(
                tx.clone(),
                OrchestrationCommand::ProviderTurnPreparing {
                    command_id: CommandId::new(),
                    thread_id: thread_id.clone(),
                    run_id: run_id.clone(),
                },
            )
            .await
            {
                Err(RuntimeError::CommandRejected(CommandRejection::RunNotQueued)) => return Ok(()),
                result => result?,
            }
            run.status = RunStatus::Preparing;
            // Queued prompts stay editable until the run leaves the queue, so
            // read their final text and current thread settings after claiming the turn.
            let state = store.load_thread(thread_id.clone()).await?;
            let mut thread = state.thread.ok_or(RuntimeError::ProjectMissing)?;
            let prompt = state
                .messages
                .into_iter()
                .find(|message| message.id == message_id)
                .ok_or(RuntimeError::MessageMissing)?;
            let project = store
                .get_project(thread.project_id.clone())
                .await?
                .ok_or(RuntimeError::ProjectMissing)?;
            if thread.worktree_isolation && thread.worktree_path.is_none() {
                let Some(root) = workspace_effects.worktrees.clone() else {
                    return Err(RuntimeError::Worktree(
                        "worktree isolation requires a configured data directory".to_owned(),
                    ));
                };
                let workspace = project.workspace_root.clone();
                let prepare_thread = thread_id.clone();
                let prepared = tokio::task::spawn_blocking(move || {
                    worktree::prepare(&workspace, &prepare_thread, &root)
                })
                .await
                .map_err(|error| RuntimeError::Worktree(error.to_string()))?
                .map_err(RuntimeError::Worktree)?;
                let PreparedWorktree { branch, path } = prepared;
                let path = path.to_string_lossy().into_owned();
                submit_command(
                    tx.clone(),
                    OrchestrationCommand::ThreadUpdate {
                        command_id: CommandId::new(),
                        thread_id: thread_id.clone(),
                        title: None,
                        model_selection: None,
                        runtime_mode: None,
                        interaction_mode: None,
                        worktree_isolation: None,
                        branch: Some(branch.clone()),
                        worktree_path: Some(path.clone()),
                    },
                )
                .await?;
                thread.branch = Some(branch);
                thread.worktree_path = Some(path);
            }
            if let Some(checkpoints) = workspace_effects.capture() {
                let baseline_project_id = thread.project_id.clone();
                let baseline_workspace = thread
                    .worktree_path
                    .clone()
                    .unwrap_or_else(|| project.workspace_root.clone());
                let baseline_thread_id = thread_id.clone();
                let baseline_run_id = run_id.clone();
                let baseline = tokio::task::spawn_blocking(move || {
                    checkpoints.capture_baseline(
                        &baseline_project_id,
                        &baseline_workspace,
                        &baseline_thread_id,
                        &baseline_run_id,
                    )
                })
                .await;
                if let Ok(capture) = baseline
                    && let Some(error) = capture.error
                {
                    tracing::warn!(%error, "failed to capture pre-turn checkpoint baseline");
                }
            }
            let stopping = store
                .load_thread(thread_id.clone())
                .await?
                .runs
                .iter()
                .any(|run| run.id == run_id && run.status == RunStatus::Interrupting);
            if stopping {
                return submit_command(
                    tx,
                    OrchestrationCommand::ProviderTurnFinished {
                        command_id: CommandId::new(),
                        thread_id,
                        run_id,
                        status: TerminalRunStatus::Interrupted,
                        error: None,
                    },
                )
                .await;
            }
            let provider_instance_id = thread.model_selection.provider_instance_id.clone();
            let provider = providers.get(&provider_instance_id)?;
            // Bound before the next await. A disable that lands while
            // attachments are prepared, or while the turn is running, removes
            // the driver from the registry. Interrupt and steer still find
            // this Arc. A new turn calls `get` and cannot start on it.
            let lease = providers.bind_turn(run_id.clone(), Arc::clone(&provider));
            let turn_provider = Arc::clone(&provider);
            let turn_instance_id = provider_instance_id.clone();
            let thread_to_close = thread_id.clone();
            let turn_result: RuntimeResult<()> = async move {
                let attachments = attachment_cache
                    .materialize(&store, &prompt)
                    .await
                    .map_err(RuntimeError::Attachment)?;
                let stopping =
                    store
                        .load_thread(thread_id.clone())
                        .await?
                        .runs
                        .iter()
                        .any(|candidate| {
                            candidate.id == run_id && candidate.status == RunStatus::Interrupting
                        });
                if stopping {
                    return submit_command(
                        tx,
                        OrchestrationCommand::ProviderTurnFinished {
                            command_id: CommandId::new(),
                            thread_id,
                            run_id,
                            status: TerminalRunStatus::Interrupted,
                            error: None,
                        },
                    )
                    .await;
                }
                let workspace_root = thread
                    .worktree_path
                    .clone()
                    .unwrap_or_else(|| project.workspace_root.clone());
                let request = ProviderTurnRequest {
                    thread,
                    run,
                    prompt,
                    attachments,
                    workspace_root,
                    permission_handler: Arc::new(permissions),
                };

                let (provider_events, mut provider_rx) = mpsc::channel(256);
                let forwarder = tokio::spawn(async move {
                    let mut carry = None;
                    let mut finished = false;
                    loop {
                        let event = match carry.take() {
                            Some(event) => event,
                            None => match provider_rx.recv().await {
                                Some(event) => event,
                                None => break,
                            },
                        };
                        let (event, next) = coalesce(event, &mut provider_rx);
                        carry = next;
                        let Some(command) = provider_event_command(event, &turn_instance_id) else {
                            continue;
                        };
                        let terminal =
                            matches!(command, OrchestrationCommand::ProviderTurnFinished { .. });
                        let (reply, rx) = oneshot::channel();
                        if tx
                            .send(RuntimeRequest::Submit {
                                command: Box::new(command),
                                files: vec![],
                                reply,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                        if matches!(rx.await, Ok(Ok(_))) && terminal {
                            finished = true;
                        }
                    }
                    finished
                });

                let result = turn_provider.start_turn(request, provider_events).await;
                let finished = forwarder.await.map_err(|_| RuntimeError::WorkerStopped)?;
                result?;
                if !finished {
                    return Err(meridian_provider::ProviderError::Runtime(
                        "Agent ended without reporting a turn outcome.".into(),
                    )
                    .into());
                }
                Ok(())
            }
            .await;
            // The turn kept the driver it started with. If that driver is no
            // longer the registered one, its session is not the next turn's
            // session, so close it before the lease drops the last Arc.
            // Acp and Codex drivers do not kill the child on drop.
            if !providers.is_current(&provider_instance_id, &provider) {
                let closed = provider.close_thread(thread_to_close).await;
                if turn_result.is_ok() {
                    closed?;
                }
            }
            drop(lease);
            turn_result
        }
    }
}

async fn execute_title_generation(
    thread_id: ThreadId,
    revision: u32,
    store: Store,
    providers: Arc<ProviderRegistry>,
    tx: mpsc::Sender<RuntimeRequest>,
) -> RuntimeResult<()> {
    let state = store.load_thread(thread_id.clone()).await?;
    if !title_generation_due(&state, revision) {
        return Ok(());
    }
    let Some(thread) = state.thread.clone() else {
        return Ok(());
    };
    let provider_instance_id = thread.model_selection.provider_instance_id.clone();
    let provider = match providers.get(&provider_instance_id) {
        Ok(provider) => provider,
        Err(meridian_provider::ProviderError::NotRegistered(_)) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !provider.descriptor().capabilities.isolated_prompts {
        return Ok(());
    }

    // The slot can be held for tens of seconds. Re-read after acquiring it so
    // a manual rename, archive/delete, or newer title committed meanwhile wins.
    let _slot = TITLE_GENERATION_SLOTS
        .acquire()
        .await
        .map_err(|_| RuntimeError::WorkerStopped)?;
    let state = store.load_thread(thread_id.clone()).await?;
    if !title_generation_due(&state, revision) {
        return Ok(());
    }
    let Some(thread) = state.thread.clone() else {
        return Ok(());
    };
    if thread.model_selection.provider_instance_id != provider_instance_id {
        return Ok(());
    }
    let context = title_context(&state);
    if context.trim().is_empty() {
        return Ok(());
    }
    let request = IsolatedPrompt {
        thread,
        prompt: title_prompt(&context),
        limit: OutputLimit::Line,
    };
    // Provider startup and agent handshakes are the common transient failures.
    // Retry those once inside the durable job. Timeouts are not retried: the
    // first model call may already have spent tokens, and a title is optional.
    let mut attempt = 0;
    let generated = loop {
        attempt += 1;
        match tokio::time::timeout(
            TITLE_PROVIDER_TIMEOUT,
            provider.answer_isolated_prompt(request.clone()),
        )
        .await
        {
            Ok(Ok(generated)) => break generated,
            Ok(Err(_)) if attempt == 1 => {}
            Ok(Err(error)) => return Err(error.into()),
            Err(_) => {
                return Err(meridian_provider::ProviderError::Runtime(
                    "title generation timed out after 30 seconds".to_owned(),
                )
                .into());
            }
        }
    };
    let Some(title) = generated else {
        return Ok(());
    };
    match submit_command(
        tx,
        OrchestrationCommand::ThreadTitleGenerated {
            command_id: CommandId::new(),
            thread_id,
            revision,
            title,
        },
    )
    .await
    {
        Err(RuntimeError::CommandRejected(CommandRejection::ThreadMissing)) => Ok(()),
        result => result,
    }
}

/// Merges provider events that queued up while the previous command was
/// committing. Under load this turns hundreds of token deltas into a few
/// commits; when the runtime keeps up, every event still commits on its own.
/// Returns the merged event and the first event that could not be merged.
fn coalesce(
    mut event: ProviderEvent,
    rx: &mut mpsc::Receiver<ProviderEvent>,
) -> (ProviderEvent, Option<ProviderEvent>) {
    const MAX_MERGED_BYTES: usize = 64 * 1024;
    loop {
        let size = match &event {
            ProviderEvent::AssistantDelta { text, .. } => text.len(),
            ProviderEvent::TurnItemUpdate { text, .. } => text.as_ref().map_or(0, String::len),
            ProviderEvent::ContextUsage { .. } => 0,
            _ => return (event, None),
        };
        if size >= MAX_MERGED_BYTES {
            return (event, None);
        }
        let Ok(next) = rx.try_recv() else {
            return (event, None);
        };
        match (&mut event, next) {
            (
                ProviderEvent::AssistantDelta {
                    message_id,
                    text,
                    stream_timing,
                    ..
                },
                ProviderEvent::AssistantDelta {
                    message_id: next_id,
                    text: next_text,
                    stream_timing: next_timing,
                    ..
                },
            ) if *message_id == next_id => {
                text.push_str(&next_text);
                if next_timing.is_some() {
                    *stream_timing = next_timing;
                }
            }
            (
                ProviderEvent::TurnItemUpdate {
                    item_id,
                    status,
                    title,
                    text,
                    payload,
                    append_text,
                    ..
                },
                ProviderEvent::TurnItemUpdate {
                    item_id: next_id,
                    status: next_status,
                    title: next_title,
                    text: next_text,
                    payload: next_payload,
                    append_text: next_append,
                    ..
                },
            ) if *item_id == next_id && (*append_text == next_append || !next_append) => {
                *status = next_status;
                if next_title.is_some() {
                    *title = next_title;
                }
                if next_payload.is_some() {
                    *payload = next_payload;
                }
                match (text.as_mut(), next_text) {
                    (Some(text), Some(next_text)) if next_append => text.push_str(&next_text),
                    (_, Some(next_text)) => *text = Some(next_text),
                    (_, None) => {}
                }
                if !next_append {
                    *append_text = false;
                }
            }
            (
                ProviderEvent::ContextUsage { usage, .. },
                ProviderEvent::ContextUsage { usage: latest, .. },
            ) => *usage = latest,
            (_, next) => return (event, Some(next)),
        }
    }
}

fn provider_event_command(
    event: ProviderEvent,
    provider_instance_id: &str,
) -> Option<OrchestrationCommand> {
    match event {
        ProviderEvent::TurnStarted { thread_id, run_id } => {
            Some(OrchestrationCommand::ProviderTurnStarted {
                command_id: CommandId::new(),
                thread_id,
                run_id,
            })
        }
        ProviderEvent::AssistantDelta {
            thread_id,
            run_id,
            message_id,
            text,
            stream_timing,
        } => Some(OrchestrationCommand::ProviderAssistantMessage {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            message_id,
            text,
            delta: true,
            stream_timing,
        }),
        ProviderEvent::TurnItemUpdate {
            thread_id,
            run_id,
            item_id,
            kind,
            status,
            title,
            text,
            payload,
            append_text,
        } => Some(OrchestrationCommand::ProviderTurnItemUpdate {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            item_id,
            kind,
            status,
            title,
            text,
            payload,
            append_text,
        }),
        ProviderEvent::PermissionRequested {
            thread_id,
            run_id,
            request_id,
            kind,
            prompt,
            payload,
        } => Some(OrchestrationCommand::ProviderPermissionRequest {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            request_id,
            kind,
            prompt,
            payload,
        }),
        ProviderEvent::UserInputClosed {
            thread_id,
            request_id,
            status,
        } => Some(OrchestrationCommand::ProviderUserInputClosed {
            command_id: CommandId::new(),
            thread_id,
            request_id,
            status,
        }),
        ProviderEvent::ContextUsage {
            thread_id,
            run_id,
            usage,
        } => Some(OrchestrationCommand::ProviderContextUsage {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            provider_instance_id: provider_instance_id.to_owned(),
            usage,
        }),
        ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status,
            error,
        } => Some(OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            status: match status {
                TerminalRunStatus::Completed => TerminalRunStatus::Completed,
                TerminalRunStatus::Failed => TerminalRunStatus::Failed,
                TerminalRunStatus::Cancelled => TerminalRunStatus::Cancelled,
                TerminalRunStatus::Interrupted => TerminalRunStatus::Interrupted,
            },
            error,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_core::domain::{TurnItemKind, TurnItemStatus};
    use meridian_core::ids::TurnItemId;

    fn git(cwd: &std::path::Path, args: &[&str]) -> String {
        let mut command = std::process::Command::new("git");
        command.args(args).current_dir(cwd);
        for key in crate::git::SCRUBBED_ENV {
            command.env_remove(key);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    #[test]
    fn deleted_thread_files_go_but_shared_and_user_owned_files_stay() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        git(&repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("base.txt"), "base").unwrap();
        git(&repo, &["add", "base.txt"]);
        git(&repo, &["commit", "-qm", "base"]);

        let effects = WorkspaceEffects {
            worktrees: Some(temp.path().join("worktrees")),
            checkpoints: Some(CheckpointStore::new(temp.path().join("checkpoints"))),
            capture_checkpoints: false,
            hosting: hosting::Hosting::default(),
        };
        let cache = AttachmentCache::new(Some(temp.path().join("cache"))).unwrap();
        let project = ProjectId::new();
        let (deleted, kept) = (ThreadId::new(), ThreadId::new());
        let prepared = worktree::prepare(
            repo.to_str().unwrap(),
            &deleted,
            effects.worktrees.as_deref().unwrap(),
        )
        .unwrap();
        // Committed work survives on the branch; the uncommitted file goes.
        std::fs::write(prepared.path.join("agent.txt"), "committed").unwrap();
        git(&prepared.path, &["add", "agent.txt"]);
        git(&prepared.path, &["commit", "-qm", "agent work"]);
        std::fs::write(prepared.path.join("draft.txt"), "uncommitted").unwrap();
        let checkpoints = effects.checkpoints.as_ref().unwrap();
        for thread in [&deleted, &kept] {
            let capture =
                checkpoints.capture(&project, repo.to_str().unwrap(), thread, &RunId::new());
            assert_eq!(capture.error, None);
        }
        let checkpoint_repo = temp
            .path()
            .join("checkpoints")
            .join(project.as_str())
            .join("git");
        let refs = || {
            git(
                &checkpoint_repo,
                &["--git-dir", ".", "for-each-ref", "--format=%(refname)"],
            )
        };
        let (photo, other) = (MessageId::new(), MessageId::new());
        std::fs::create_dir_all(temp.path().join("cache")).unwrap();
        let cached = |id: &MessageId| {
            temp.path()
                .join("cache")
                .join(format!("{}-0.png", attachments::cache_prefix(id)))
        };
        std::fs::write(cached(&photo), b"png").unwrap();
        std::fs::write(cached(&other), b"png").unwrap();

        let user_checkout = temp.path().join("user-checkout");
        std::fs::create_dir(&user_checkout).unwrap();
        assert_eq!(
            effects.managed_worktree(&kept, Some(user_checkout.to_str().unwrap())),
            None,
            "a worktree the client named is never removed"
        );
        delete_thread_files(
            &effects,
            &cache,
            &deleted,
            &project,
            Some(prepared.path.to_str().unwrap()),
            std::slice::from_ref(&photo),
        )
        .unwrap();

        assert!(!prepared.path.exists());
        assert!(!git(&repo, &["worktree", "list"]).contains(deleted.as_str()));
        assert_eq!(
            git(&repo, &["show", &format!("{}:agent.txt", prepared.branch)]),
            "committed"
        );
        assert_eq!(
            refs().trim(),
            format!("refs/heads/thread-{}", kept.as_str())
        );
        assert!(!cached(&photo).exists());
        assert!(cached(&other).exists());
        assert!(user_checkout.exists());

        // The last thread of a project takes its shadow repository with it.
        delete_thread_files(&effects, &cache, &kept, &project, None, &[]).unwrap();
        assert!(
            !temp
                .path()
                .join("checkpoints")
                .join(project.as_str())
                .exists()
        );
        // Running again finds nothing left to do.
        delete_thread_files(
            &effects,
            &cache,
            &deleted,
            &project,
            Some(prepared.path.to_str().unwrap()),
            &[photo],
        )
        .unwrap();
    }

    fn delta(message_id: &MessageId, text: &str) -> ProviderEvent {
        ProviderEvent::AssistantDelta {
            thread_id: ThreadId::parse("thr_test").unwrap(),
            run_id: RunId::parse("run_test").unwrap(),
            message_id: message_id.clone(),
            text: text.to_owned(),
            stream_timing: None,
        }
    }

    fn item(item_id: &TurnItemId, text: &str, append_text: bool) -> ProviderEvent {
        ProviderEvent::TurnItemUpdate {
            thread_id: ThreadId::parse("thr_test").unwrap(),
            run_id: RunId::parse("run_test").unwrap(),
            item_id: item_id.clone(),
            kind: TurnItemKind::Reasoning,
            status: TurnItemStatus::Streaming,
            title: None,
            text: Some(text.to_owned()),
            payload: None,
            append_text,
        }
    }

    #[test]
    fn queued_deltas_for_one_message_merge_and_stop_at_other_events() {
        use meridian_core::domain::AssistantStreamTiming;

        let (tx, mut rx) = mpsc::channel(16);
        let first = MessageId::new();
        let second = MessageId::new();
        let timing = AssistantStreamTiming {
            first_chunk_bytes: 1,
            streamed_bytes: 2,
            elapsed_ms: 500,
        };
        let mut second_chunk = delta(&first, "b");
        if let ProviderEvent::AssistantDelta { stream_timing, .. } = &mut second_chunk {
            *stream_timing = Some(timing);
        }
        tx.try_send(second_chunk).unwrap();
        tx.try_send(delta(&first, "c")).unwrap();
        tx.try_send(delta(&second, "x")).unwrap();
        let (merged, next) = coalesce(delta(&first, "a"), &mut rx);
        assert!(
            matches!(merged, ProviderEvent::AssistantDelta { ref text, stream_timing, .. }
            if text == "abc" && stream_timing == Some(timing))
        );
        assert!(
            matches!(next, Some(ProviderEvent::AssistantDelta { ref message_id, .. }) if *message_id == second)
        );
    }

    #[test]
    fn appended_item_text_merges_and_a_replacement_wins() {
        let (tx, mut rx) = mpsc::channel(16);
        let id = TurnItemId::new();
        tx.try_send(item(&id, "2", true)).unwrap();
        tx.try_send(item(&id, "3", true)).unwrap();
        let (merged, next) = coalesce(item(&id, "1", true), &mut rx);
        assert!(next.is_none());
        assert!(matches!(
            merged,
            ProviderEvent::TurnItemUpdate { ref text, append_text: true, .. } if text.as_deref() == Some("123")
        ));

        tx.try_send(item(&id, "final", false)).unwrap();
        let (merged, _) = coalesce(item(&id, "x", true), &mut rx);
        assert!(matches!(
            merged,
            ProviderEvent::TurnItemUpdate { ref text, append_text: false, .. } if text.as_deref() == Some("final")
        ));
    }

    #[test]
    fn a_replacement_followed_by_appends_keeps_replace_semantics() {
        let (tx, mut rx) = mpsc::channel(16);
        let id = TurnItemId::new();
        tx.try_send(item(&id, "+more", true)).unwrap();
        let (merged, next) = coalesce(item(&id, "base", false), &mut rx);
        assert!(next.is_some(), "append after replace must not merge");
        assert!(matches!(
            merged,
            ProviderEvent::TurnItemUpdate { ref text, append_text: false, .. } if text.as_deref() == Some("base")
        ));
    }

    #[test]
    fn queued_usage_reports_collapse_to_the_latest() {
        use meridian_core::domain::ContextUsage;

        let usage = |used| ProviderEvent::ContextUsage {
            thread_id: ThreadId::parse("thr_test").unwrap(),
            run_id: RunId::parse("run_test").unwrap(),
            usage: ContextUsage::new(used, Some(100)),
        };
        let (tx, mut rx) = mpsc::channel(16);
        tx.try_send(usage(2)).unwrap();
        tx.try_send(usage(3)).unwrap();
        tx.try_send(delta(&MessageId::new(), "x")).unwrap();
        let (merged, next) = coalesce(usage(1), &mut rx);
        assert_eq!(merged, usage(3));
        assert!(matches!(next, Some(ProviderEvent::AssistantDelta { .. })));
    }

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

    /// Records that its turn started and finishes it at once.
    struct StartRecorder(Arc<std::sync::atomic::AtomicBool>);

    #[async_trait]
    impl meridian_provider::ProviderDriver for StartRecorder {
        fn instance_id(&self) -> &str {
            "recorder"
        }

        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor {
                instance_id: "recorder".to_owned(),
                display_name: "Recorder".to_owned(),
                driver: "test".to_owned(),
                capabilities: Default::default(),
            }
        }

        async fn start_turn(
            &self,
            request: ProviderTurnRequest,
            events: mpsc::Sender<ProviderEvent>,
        ) -> Result<(), meridian_provider::ProviderError> {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            events
                .send(ProviderEvent::TurnFinished {
                    thread_id: request.thread.id,
                    run_id: request.run.id,
                    status: TerminalRunStatus::Completed,
                    error: None,
                })
                .await
                .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)
        }
    }

    #[tokio::test]
    async fn a_turn_claimed_before_a_commit_waits_for_the_commit() {
        use meridian_core::git::{GitAction, GitFailure, GitFailureKind, GitOperationResult};
        use meridian_core::ids::GitOperationId;
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let (tx, rx) = mpsc::channel(64);
        let ready = Arc::new(Notify::new());
        tokio::spawn(
            RuntimeActor {
                store: store.clone(),
                rx,
                notifications: broadcast::channel(64).0,
                permissions: PermissionBroker::default(),
                outbox_ready: ready.clone(),
                capture_checkpoints: false,
            }
            .run(),
        );
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(StartRecorder(started.clone())));
        let (_shutdown, owner) = watch::channel(());
        // No `run` loop: the test claims effects itself, in the order
        // that opens the window.
        let worker = OutboxWorker {
            store: store.clone(),
            providers: Arc::new(providers),
            tx: tx.clone(),
            permissions: PermissionBroker::default(),
            workspace_effects: WorkspaceEffects {
                worktrees: None,
                checkpoints: None,
                capture_checkpoints: false,
                hosting: hosting::Hosting::default(),
            },
            attachment_cache: Arc::new(
                AttachmentCache::new(Some(temp.path().join("cache"))).unwrap(),
            ),
            ready,
            _database_lock: DatabaseLock::acquire(&store, owner).await.unwrap(),
        };
        let now = Utc::now();
        let project_id = ProjectId::new();
        store
            .upsert_project(Project {
                id: project_id.clone(),
                title: "Project".to_owned(),
                workspace_root: temp.path().to_string_lossy().into_owned(),
                created_at: now,
                updated_at: now,
                archived_at: None,
            })
            .await
            .unwrap();
        let thread_id = ThreadId::new();
        submit_command(
            tx.clone(),
            OrchestrationCommand::ThreadCreate {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                project_id,
                title: "Race".to_owned(),
                model_selection: ModelSelection {
                    provider_instance_id: "recorder".to_owned(),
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
                    text: "edit files".to_owned(),
                    attachments: vec![],
                    output_schema: None,
                }),
            },
        )
        .await
        .unwrap();
        let is_turn =
            |effect: &OutboxEffect| matches!(effect.intent, EffectIntent::StartProviderTurn { .. });
        let run_status =
            || async { store.load_thread(thread_id.clone()).await.unwrap().runs[0].status };

        // The worker claims the turn, then the commit is accepted while
        // the run is still queued.
        let mut claimed = store.claim_effects(10).await.unwrap();
        assert!(claimed.len() == 1 && is_turn(&claimed[0]), "{claimed:?}");
        let operation_id = GitOperationId::new();
        submit_command(
            tx.clone(),
            OrchestrationCommand::GitOperationRequest {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                operation_id: operation_id.clone(),
                action: GitAction::Commit {
                    message: "Commit".to_owned(),
                    paths: vec![],
                },
                allow_default_branch: false,
            },
        )
        .await
        .unwrap();
        worker.clone().execute(claimed.remove(0)).await;
        assert!(
            !started.load(std::sync::atomic::Ordering::SeqCst),
            "the agent started while the commit was in flight"
        );
        assert_eq!(run_status().await, RunStatus::Queued);

        // Back in the queue unrun, and held there until the commit settles.
        let claimable = store.claim_effects(10).await.unwrap();
        assert!(
            claimable.len() == 1
                && matches!(claimable[0].intent, EffectIntent::RunGitOperation { .. }),
            "{claimable:?}"
        );
        submit_command(
            tx.clone(),
            OrchestrationCommand::GitOperationSettled {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                operation_id,
                result: GitOperationResult::Failed(GitFailure::new(
                    GitFailureKind::NothingToCommit,
                    "There are no changes to commit.",
                )),
            },
        )
        .await
        .unwrap();
        store
            .complete_effect(claimable[0].effect_id.clone(), None)
            .await
            .unwrap();
        let mut claimed = store.claim_effects(10).await.unwrap();
        assert!(claimed.len() == 1 && is_turn(&claimed[0]), "{claimed:?}");
        worker.clone().execute(claimed.remove(0)).await;
        assert!(started.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(run_status().await, RunStatus::Completed);
    }
}
