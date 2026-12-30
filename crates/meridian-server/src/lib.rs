mod actor;
mod agent_settings;
pub mod agents;
pub mod attachments;
pub mod checkpoint;
pub mod custom_models;
mod database_lock;
mod delegation;
mod error;
pub mod git;
pub mod hosting;
mod input;
mod live_threads;
mod outbox;
mod permissions;
#[cfg(test)]
mod played;
mod project_delete;
mod projects;
mod retention;
mod reverts;
pub mod search;
mod source_control;
mod sub_agents;
pub mod terminal;
#[cfg(test)]
mod tests;
mod thread_commands;
pub mod transport;
mod turn_context;
mod turn_events;
mod turn_snapshots;
pub mod workspace_files;
pub mod worktree;

use actor::{RuntimeActor, RuntimeRequest, WorkspaceEffects};
use attachments::{AttachmentCache, AttachmentUpload};
use checkpoint::CheckpointStore;
use database_lock::DatabaseLock;
use delegation::Delegation;
pub use delegation::{ADDRESS_VAR, RelayCommand, SERVER_NAME, TOKEN_VAR, relay};
pub use error::{RuntimeError, RuntimeResult};
pub use input::{
    AcceptedCommand, CreateProjectInput, CreateThreadInput, DispatchMessageInput,
    UpdateThreadInput, WorkspaceBranch,
};
use live_threads::LiveThreads;
use meridian_core::domain::ThreadState;
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::OrchestrationCommand;
use meridian_provider::ProviderRegistry;
use meridian_store::Store;
pub use meridian_store::StoredEvent;
use outbox::OutboxWorker;
pub use permissions::PermissionBroker;
pub use project_delete::DeletedProject;
use retention::RetentionSweep;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use terminal::TerminalService;
use tokio::sync::{Notify, Semaphore, broadcast, mpsc, oneshot, watch};

#[derive(Clone)]
pub struct Runtime {
    tx: mpsc::Sender<RuntimeRequest>,
    store: Store,
    notifications: broadcast::Sender<Vec<StoredEvent>>,
    project_changes: watch::Sender<()>,
    permissions: PermissionBroker,
    providers: Arc<ProviderRegistry>,
    delegation: Arc<OnceLock<Delegation>>,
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
        mut workspace_effects: WorkspaceEffects,
        custom_models: Option<Arc<custom_models::CustomModels>>,
        agents: Option<Arc<agents::Agents>>,
    ) -> RuntimeResult<Self> {
        let (lifetime, shutdown) = watch::channel(());
        workspace_effects.checkpoints = workspace_effects
            .checkpoints
            .map(|checkpoints| checkpoints.stopping_with(shutdown.clone()));
        let database_lock = DatabaseLock::acquire(&store, shutdown.clone()).await?;
        let attachment_cache = Arc::new(
            AttachmentCache::new(store.attachment_cache_path()).map_err(|_| {
                RuntimeError::Attachment("Could not prepare attachment storage.".into())
            })?,
        );
        tokio::spawn(attachments::upgrade::run(
            store.clone(),
            attachment_cache.clone(),
            database_lock.clone(),
            shutdown.clone(),
        ));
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
            live: LiveThreads::default(),
            capture_checkpoints: workspace_effects.capture_checkpoints,
        };
        tokio::spawn(actor.run());

        let terminal = TerminalService::default();
        let retention = RetentionSweep {
            store: store.clone(),
            tx: tx.clone(),
            workspace_effects: workspace_effects.clone(),
            terminal: terminal.clone(),
            database: database_lock.clone(),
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

    pub async fn enable_delegation(&self, relay: RelayCommand) -> std::io::Result<()> {
        let providers = self.providers.clone();
        let delegation = Delegation::start(providers, relay, self.shutdown.clone()).await?;
        let _ = self.delegation.set(delegation);
        Ok(())
    }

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
