//! Orchestration runtime and client-facing server services.

pub mod checkpoint;
pub mod custom_models;
pub mod transport;
pub mod worktree;

use async_trait::async_trait;
use checkpoint::CheckpointStore;
use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, Project, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{
    CheckpointCapture, CommandRejection, EffectIntent, MessageInput, OrchestrationCommand,
    Orchestrator, TerminalRunStatus,
};
use meridian_provider::{
    ModelOption, PermissionHandler, PermissionRequest, ProviderDescriptor, ProviderEvent,
    ProviderRegistry, ProviderTurnRequest,
};
use meridian_store::{OutboxEffect, Store, StoreError, StoredEvent};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, mpsc, oneshot};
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
}

impl PermissionBroker {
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
}

pub type RuntimeResult<T> = Result<T, RuntimeError>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateProjectInput {
    pub project_id: ProjectId,
    pub title: String,
    pub workspace_root: String,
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
    checkpoints: Option<CheckpointStore>,
}

struct RuntimeActor {
    store: Store,
    providers: Arc<ProviderRegistry>,
    rx: mpsc::Receiver<RuntimeRequest>,
    tx: mpsc::Sender<RuntimeRequest>,
    notifications: broadcast::Sender<Vec<StoredEvent>>,
    permissions: PermissionBroker,
    workspace_effects: WorkspaceEffects,
}

impl RuntimeActor {
    async fn run(mut self) {
        while let Some(request) = self.rx.recv().await {
            match request {
                RuntimeRequest::Submit { command, reply } => {
                    let _ = reply.send(self.handle_command(*command).await);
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
    ) -> RuntimeResult<AcceptedCommand> {
        let thread_id = command.thread_id().clone();
        let state = self.store.load_thread(thread_id).await?;
        let mut decision = Orchestrator::decide(&state, &command, Utc::now())?;
        if self.workspace_effects.checkpoints.is_none() {
            decision
                .effects
                .retain(|effect| !matches!(effect, EffectIntent::CaptureCheckpoint { .. }));
        }
        let outcome = self.store.append_command(command, decision.clone()).await?;
        let accepted = AcceptedCommand {
            duplicate: outcome.duplicate,
            first_sequence: outcome.first_sequence,
            last_sequence: outcome.last_sequence,
        };

        if outcome.duplicate {
            return Ok(accepted);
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

        if !decision.effects.is_empty() {
            spawn_outbox_drain(
                self.store.clone(),
                self.providers.clone(),
                self.tx.clone(),
                self.permissions.clone(),
                self.workspace_effects.clone(),
            );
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
    notifications: broadcast::Sender<Vec<StoredEvent>>,
    permissions: PermissionBroker,
    providers: Arc<ProviderRegistry>,
    custom_models: Option<Arc<custom_models::CustomModels>>,
}

impl Runtime {
    pub async fn new(store: Store, providers: ProviderRegistry) -> RuntimeResult<Self> {
        Self::with_workspace_effects(store, providers, WorkspaceEffects::default(), None).await
    }

    /// Managed worktrees and file-change checkpoints are independent. A normal
    /// turn can start without running any project filesystem or Git work.
    pub async fn with_workspace(
        store: Store,
        providers: ProviderRegistry,
        data_dir: PathBuf,
        checkpoints: bool,
    ) -> RuntimeResult<Self> {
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
                checkpoints: checkpoints
                    .then(|| CheckpointStore::new(data_dir.join("checkpoints"))),
            },
            Some(Arc::new(custom_models)),
        )
        .await
    }

    async fn with_workspace_effects(
        store: Store,
        providers: ProviderRegistry,
        workspace_effects: WorkspaceEffects,
        custom_models: Option<Arc<custom_models::CustomModels>>,
    ) -> RuntimeResult<Self> {
        let providers = Arc::new(providers);
        let (tx, rx) = mpsc::channel(1024);
        let (notifications, _) = broadcast::channel(1024);
        let permissions = PermissionBroker::default();
        let actor = RuntimeActor {
            store: store.clone(),
            providers: providers.clone(),
            rx,
            tx: tx.clone(),
            notifications: notifications.clone(),
            permissions: permissions.clone(),
            workspace_effects: workspace_effects.clone(),
        };
        tokio::spawn(actor.run());

        store.requeue_running_effects().await?;
        spawn_outbox_drain(
            store.clone(),
            providers.clone(),
            tx.clone(),
            permissions.clone(),
            workspace_effects.clone(),
        );

        Ok(Self {
            tx,
            notifications,
            permissions,
            providers,
            custom_models,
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

    pub fn subscribe_events(&self) -> broadcast::Receiver<Vec<StoredEvent>> {
        self.notifications.subscribe()
    }

    pub async fn submit(&self, command: OrchestrationCommand) -> RuntimeResult<AcceptedCommand> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::Submit {
                command: Box::new(command),
                reply,
            })
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
        rx.await.map_err(|_| RuntimeError::WorkerStopped)?
    }

    pub async fn load_thread(&self, thread_id: ThreadId) -> RuntimeResult<ThreadState> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::LoadThread { thread_id, reply })
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
        rx.await.map_err(|_| RuntimeError::WorkerStopped)?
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
        self.submit(OrchestrationCommand::ThreadCreate {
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
        })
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

    pub async fn dispatch_message(
        &self,
        input: DispatchMessageInput,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: input.thread_id,
            message_id: input.message_id,
            text: input.text,
            attachments: vec![],
            output_schema: None,
        })
        .await
    }

    pub async fn resolve_permission(
        &self,
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        decision: PermissionDecision,
    ) -> RuntimeResult<AcceptedCommand> {
        let accepted = self
            .submit(OrchestrationCommand::PermissionResolve {
                command_id: CommandId::new(),
                thread_id,
                request_id: request_id.clone(),
                decision: decision.clone(),
            })
            .await?;
        self.permissions.resolve(&request_id.to_string(), decision);
        Ok(accepted)
    }

    pub async fn interrupt_run(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> RuntimeResult<AcceptedCommand> {
        let open_requests = self
            .load_thread(thread_id.clone())
            .await?
            .runtime_requests
            .into_iter()
            .filter(|request| {
                request.run_id.as_ref() == Some(&run_id) && request.resolved_at.is_none()
            })
            .map(|request| request.id)
            .collect::<Vec<_>>();
        let accepted = self
            .submit(OrchestrationCommand::RunInterrupt {
                command_id: CommandId::new(),
                thread_id,
                run_id,
                reason: Some("user requested interruption".to_owned()),
            })
            .await?;
        for request_id in open_requests {
            self.permissions
                .resolve(&request_id.to_string(), PermissionDecision::Cancel);
        }
        Ok(accepted)
    }

    pub fn permission_broker(&self) -> &PermissionBroker {
        &self.permissions
    }
}

fn spawn_outbox_drain(
    store: Store,
    providers: Arc<ProviderRegistry>,
    tx: mpsc::Sender<RuntimeRequest>,
    permissions: PermissionBroker,
    workspace_effects: WorkspaceEffects,
) {
    tokio::spawn(async move {
        loop {
            let effects = match store.claim_effects(64).await {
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
                spawn_outbox_effect(
                    effect,
                    store.clone(),
                    providers.clone(),
                    tx.clone(),
                    permissions.clone(),
                    workspace_effects.clone(),
                );
            }
        }
    });
}

fn spawn_outbox_effect(
    effect: OutboxEffect,
    store: Store,
    providers: Arc<ProviderRegistry>,
    tx: mpsc::Sender<RuntimeRequest>,
    permissions: PermissionBroker,
    workspace_effects: WorkspaceEffects,
) {
    let effect_id = effect.effect_id.clone();
    tokio::spawn(async move {
        let failed_turn = match &effect.intent {
            EffectIntent::StartProviderTurn {
                thread_id, run_id, ..
            } => Some((thread_id.clone(), run_id.clone())),
            _ => None,
        };
        let result = execute_effect(
            effect.intent,
            store.clone(),
            providers,
            tx.clone(),
            permissions,
            workspace_effects,
        )
        .await;
        let error = result.as_ref().err().map(ToString::to_string);
        if let Some(error_message) = &error
            && let Some((thread_id, run_id)) = failed_turn
        {
            submit_fire_and_forget(
                tx,
                OrchestrationCommand::ProviderTurnFinished {
                    command_id: CommandId::new(),
                    thread_id,
                    run_id,
                    status: TerminalRunStatus::Failed,
                    error: Some(error_message.clone()),
                },
            );
        }
        if let Err(store_error) = store.complete_effect(effect_id, error).await {
            tracing::warn!(%store_error, "failed to complete outbox effect");
        }
    });
}

fn submit_fire_and_forget(tx: mpsc::Sender<RuntimeRequest>, command: OrchestrationCommand) {
    tokio::spawn(async move {
        let (reply, _rx) = oneshot::channel();
        let _ = tx
            .send(RuntimeRequest::Submit {
                command: Box::new(command),
                reply,
            })
            .await;
    });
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
    let (reply, rx) = oneshot::channel();
    tx.send(RuntimeRequest::Submit {
        command: Box::new(command),
        reply,
    })
    .await
    .map_err(|_| RuntimeError::WorkerStopped)?;
    rx.await.map_err(|_| RuntimeError::WorkerStopped)??;
    Ok(())
}

async fn execute_effect(
    effect: EffectIntent,
    store: Store,
    providers: Arc<ProviderRegistry>,
    tx: mpsc::Sender<RuntimeRequest>,
    permissions: PermissionBroker,
    workspace_effects: WorkspaceEffects,
) -> RuntimeResult<()> {
    match effect {
        EffectIntent::OpenProviderSession { .. } => Ok(()),
        EffectIntent::CaptureCheckpoint { thread_id, run_id } => {
            let Some(checkpoints) = workspace_effects.checkpoints else {
                return Ok(());
            };
            let state = store.load_thread(thread_id.clone()).await?;
            let thread = state.thread.ok_or(RuntimeError::ProjectMissing)?;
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
        EffectIntent::CloseProviderSession {
            thread_id,
            provider_instance_id,
        } => match providers.get(&provider_instance_id) {
            Ok(provider) => Ok(provider.close_thread(thread_id).await?),
            // A provider removed from the configuration holds no session.
            Err(meridian_provider::ProviderError::NotRegistered(_)) => Ok(()),
            Err(error) => Err(error.into()),
        },
        EffectIntent::InterruptProviderTurn { thread_id, run_id } => {
            let state = store.load_thread(thread_id.clone()).await?;
            let thread = state.thread.ok_or(RuntimeError::ProjectMissing)?;
            let provider = providers.get(&thread.model_selection.provider_instance_id)?;
            provider.interrupt_turn(thread_id, run_id).await?;
            Ok(())
        }
        EffectIntent::StartProviderTurn {
            thread_id,
            run_id,
            message_id,
        } => {
            let state = store.load_thread(thread_id.clone()).await?;
            let mut thread = state.thread.ok_or(RuntimeError::ProjectMissing)?;
            let run = state
                .runs
                .iter()
                .find(|run| run.id == run_id)
                .cloned()
                .ok_or(RuntimeError::RunMissing)?;
            let prompt = state
                .messages
                .iter()
                .find(|message| message.id == message_id)
                .cloned()
                .ok_or(RuntimeError::MessageMissing)?;
            let project = store
                .get_project(thread.project_id.clone())
                .await?
                .ok_or(RuntimeError::ProjectMissing)?;
            if thread.worktree_isolation && thread.worktree_path.is_none() {
                let Some(root) = workspace_effects.worktrees else {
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
            if let Some(checkpoints) = workspace_effects.checkpoints {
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
            let provider = providers.get(&thread.model_selection.provider_instance_id)?;
            let workspace_root = thread
                .worktree_path
                .clone()
                .unwrap_or_else(|| project.workspace_root.clone());
            let request = ProviderTurnRequest {
                thread,
                run,
                prompt,
                workspace_root,
                permission_handler: Arc::new(permissions),
            };

            let (provider_events, mut provider_rx) = mpsc::channel(256);
            let forwarder = tokio::spawn(async move {
                let mut carry = None;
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
                    let Some(command) = provider_event_command(event) else {
                        continue;
                    };
                    let (reply, rx) = oneshot::channel();
                    if tx
                        .send(RuntimeRequest::Submit {
                            command: Box::new(command),
                            reply,
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                    let _ = rx.await;
                }
            });

            let result = provider.start_turn(request, provider_events).await;
            let _ = forwarder.await;
            result?;
            Ok(())
        }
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
            (_, next) => return (event, Some(next)),
        }
    }
}

fn provider_event_command(event: ProviderEvent) -> Option<OrchestrationCommand> {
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
