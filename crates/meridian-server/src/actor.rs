use super::attachments::upgrade::warn_mislabeled;
use super::checkpoint::CheckpointStore;
use super::error::{RuntimeError, RuntimeResult};
use super::input::AcceptedCommand;
use super::live_threads::{LiveThread, LiveThreads};
use super::permissions::PermissionBroker;
use super::{hosting, project_delete, worktree};
use chrono::Utc;
use meridian_core::domain::{Project, ThreadState};
use meridian_core::ids::{ProjectId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, EffectIntent, OrchestrationCommand, Orchestrator,
};
use meridian_store::{Store, StoreError, StoredEvent};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{Notify, broadcast, mpsc, oneshot};

pub(super) enum RuntimeRequest {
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
pub(super) struct WorkspaceEffects {
    pub(super) worktrees: Option<PathBuf>,
    pub(super) checkpoints: Option<CheckpointStore>,
    pub(super) capture_checkpoints: bool,
    pub(super) hosting: hosting::Hosting,
}

impl WorkspaceEffects {
    pub(super) fn capture(&self) -> Option<CheckpointStore> {
        self.checkpoints
            .clone()
            .filter(|_| self.capture_checkpoints)
    }

    pub(super) fn managed_worktree(
        &self,
        thread_id: &ThreadId,
        path: Option<&str>,
    ) -> Option<PathBuf> {
        let managed = worktree::managed_path(self.worktrees.as_deref()?, thread_id);
        (path? == managed.to_string_lossy()).then_some(managed)
    }
}

struct Prepared {
    decision: CommandDecision,
    staged: Option<RuntimeRequestId>,
}

pub(super) struct RuntimeActor {
    pub(super) store: Store,
    pub(super) rx: mpsc::Receiver<RuntimeRequest>,
    pub(super) notifications: broadcast::Sender<Vec<StoredEvent>>,
    pub(super) permissions: PermissionBroker,
    pub(super) outbox_ready: Arc<Notify>,
    pub(super) live: LiveThreads,
    pub(super) capture_checkpoints: bool,
}

impl RuntimeActor {
    pub(super) async fn run(mut self) {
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

    fn prepare(
        &self,
        state: &ThreadState,
        command: &OrchestrationCommand,
    ) -> Result<Prepared, CommandRejection> {
        let mut decision = Orchestrator::decide(state, command, Utc::now())?;
        if !self.capture_checkpoints {
            decision
                .effects
                .retain(|effect| !matches!(effect, EffectIntent::CaptureCheckpoint { .. }));
        }
        let OrchestrationCommand::UserInputResolve {
            request_id,
            answers,
            ..
        } = command
        else {
            return Ok(Prepared {
                decision,
                staged: None,
            });
        };
        if !self.permissions.stage_input(request_id, answers.clone()) {
            return Err(CommandRejection::RuntimeRequestMissing);
        }
        Ok(Prepared {
            decision,
            staged: Some(request_id.clone()),
        })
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
        if let OrchestrationCommand::ThreadCreate { project_id, .. } = &command
            && self.store.get_project(project_id.clone()).await?.is_none()
        {
            return Err(RuntimeError::ProjectNotFound);
        }
        let mut thread = match self.live.take(&thread_id) {
            Some(thread) => thread,
            None => LiveThread::from(self.store.load_thread(thread_id.clone()).await?),
        };
        let Prepared { decision, staged } = match self.prepare(thread.state(), &command) {
            Ok(prepared) => prepared,
            Err(rejection) => {
                self.live.keep(thread_id, thread, Instant::now());
                if matches!(
                    command,
                    OrchestrationCommand::ThreadRewind { .. }
                        | OrchestrationCommand::ThreadRewindUndo { .. }
                ) && let Some(receipt) = self.store.receipt(command).await?
                {
                    return Ok(AcceptedCommand {
                        duplicate: true,
                        first_sequence: receipt.first_sequence,
                        last_sequence: receipt.last_sequence,
                    });
                }
                return Err(rejection.into());
            }
        };
        let wake_outbox = !decision.effects.is_empty()
            || matches!(
                command,
                OrchestrationCommand::QueueResume { .. }
                    | OrchestrationCommand::RunCancelQueued { .. }
                    | OrchestrationCommand::RunInterrupt { .. }
            );
        #[expect(clippy::disallowed_methods)]
        let saved = self
            .store
            .append_command_with_files(command, decision.clone(), files)
            .await;
        let outcome = match saved {
            Ok(outcome) => outcome,
            Err(error) => {
                if let Some(id) = staged {
                    self.permissions.unstage_input(&id);
                }
                return Err(match error {
                    StoreError::ThreadExists => CommandRejection::ThreadAlreadyExists.into(),
                    error => error.into(),
                });
            }
        };
        let accepted = AcceptedCommand {
            duplicate: outcome.duplicate,
            first_sequence: outcome.first_sequence,
            last_sequence: outcome.last_sequence,
        };

        if outcome.duplicate {
            self.live.keep(thread_id, thread, Instant::now());
            return Ok(accepted);
        }

        if wake_outbox {
            self.outbox_ready.notify_one();
        }
        for message_id in &outcome.mislabeled {
            warn_mislabeled(message_id);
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
            thread.apply(&committed);
            let _ = self.notifications.send(committed);
        }
        self.live.keep(thread_id, thread, Instant::now());

        Ok(accepted)
    }
}

pub(super) async fn submit_command(
    tx: mpsc::Sender<RuntimeRequest>,
    command: OrchestrationCommand,
) -> RuntimeResult<()> {
    submit_accepted(tx, command).await.map(drop)
}

pub(super) async fn submit_accepted(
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
mod tests;
