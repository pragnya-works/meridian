//! Orchestration runtime and client-facing server services.

pub mod transport;

use async_trait::async_trait;
use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, Project, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{
    CommandRejection, EffectIntent, MessageInput, OrchestrationCommand, Orchestrator,
    TerminalRunStatus,
};
use meridian_provider::{
    PermissionHandler, PermissionRequest, ProviderEvent, ProviderRegistry, ProviderTurnRequest,
};
use meridian_store::{OutboxEffect, Store, StoreError, StoredEvent};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, mpsc, oneshot};

#[derive(Clone, Debug, Default)]
pub struct PermissionBroker {
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<PermissionDecision>>>>,
}

impl PermissionBroker {
    fn register(&self, key: String) -> oneshot::Receiver<PermissionDecision> {
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .expect("permission broker poisoned")
            .insert(key, tx);
        rx
    }

    pub fn resolve(&self, key: &str, decision: PermissionDecision) -> bool {
        self.pending
            .lock()
            .expect("permission broker poisoned")
            .remove(key)
            .is_some_and(|tx| tx.send(decision).is_ok())
    }
}

#[async_trait]
impl PermissionHandler for PermissionBroker {
    async fn request_permission(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, meridian_provider::ProviderError> {
        let key = request.request_id.to_string();
        let rx = self.register(key);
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
    #[error("provider error: {0}")]
    Provider(#[from] meridian_provider::ProviderError),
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
    pub initial_message: Option<MessageInput>,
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

struct RuntimeActor {
    store: Store,
    providers: Arc<ProviderRegistry>,
    rx: mpsc::Receiver<RuntimeRequest>,
    tx: mpsc::Sender<RuntimeRequest>,
    notifications: broadcast::Sender<Vec<StoredEvent>>,
    permissions: PermissionBroker,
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
        let decision = Orchestrator::decide(&state, &command, Utc::now())?;
        let outcome = self.store.append_command(command, decision.clone()).await?;
        let accepted = AcceptedCommand {
            duplicate: outcome.duplicate,
            first_sequence: outcome.first_sequence,
            last_sequence: outcome.last_sequence,
        };

        if outcome.duplicate {
            return Ok(accepted);
        }

        let count = (outcome.last_sequence - outcome.first_sequence + 1).max(0) as usize;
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
}

impl Runtime {
    pub async fn new(store: Store, providers: ProviderRegistry) -> RuntimeResult<Self> {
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
        };
        tokio::spawn(actor.run());

        store.requeue_running_effects().await?;
        spawn_outbox_drain(
            store.clone(),
            providers.clone(),
            tx.clone(),
            permissions.clone(),
        );

        Ok(Self {
            tx,
            notifications,
            permissions,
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
            initial_message: input.initial_message,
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
        self.submit(OrchestrationCommand::RunInterrupt {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            reason: Some("user requested interruption".to_owned()),
        })
        .await
    }
}

fn spawn_outbox_drain(
    store: Store,
    providers: Arc<ProviderRegistry>,
    tx: mpsc::Sender<RuntimeRequest>,
    permissions: PermissionBroker,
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

async fn execute_effect(
    effect: EffectIntent,
    store: Store,
    providers: Arc<ProviderRegistry>,
    tx: mpsc::Sender<RuntimeRequest>,
    permissions: PermissionBroker,
) -> RuntimeResult<()> {
    match effect {
        EffectIntent::OpenProviderSession { .. } | EffectIntent::CaptureCheckpoint { .. } => Ok(()),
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
            let thread = state.thread.ok_or(RuntimeError::ProjectMissing)?;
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
            let provider = providers.get(&thread.model_selection.provider_instance_id)?;
            let request = ProviderTurnRequest {
                thread,
                run,
                prompt,
                workspace_root: project.workspace_root,
                permission_handler: Arc::new(permissions),
            };

            let (provider_events, mut provider_rx) = mpsc::channel(256);
            let forwarder = tokio::spawn(async move {
                while let Some(event) = provider_rx.recv().await {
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
        } => Some(OrchestrationCommand::ProviderAssistantMessage {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            message_id,
            text,
            delta: true,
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
