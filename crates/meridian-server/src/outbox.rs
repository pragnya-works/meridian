mod files;
mod steering;
#[cfg(test)]
mod tests;
mod titles;
mod turns;

use crate::actor::{RuntimeRequest, WorkspaceEffects, submit_command};
use crate::attachments::AttachmentCache;
use crate::database_lock::DatabaseLock;
use crate::delegation::{Delegation, Holder};
use crate::error::{RuntimeError, RuntimeResult};
use crate::permissions::PermissionBroker;
use crate::worktree::Source;
use crate::{reverts, source_control, sub_agents, turn_snapshots};
use files::{DeletedThread, delete_thread_files};
use meridian_core::domain::RunStatus;
use meridian_core::ids::{CommandId, RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{
    CheckpointCapture, CommandRejection, EffectIntent, OrchestrationCommand, TerminalRunStatus,
};
use meridian_core::user_input::InputStatus;
use meridian_provider::ProviderRegistry;
use meridian_store::{OutboxEffect, Store};
use std::sync::{Arc, OnceLock};
use titles::execute_title_generation;
use tokio::sync::{Notify, mpsc, oneshot, watch};

#[derive(Clone)]
pub(crate) struct OutboxWorker {
    pub(crate) store: Store,
    pub(crate) providers: Arc<ProviderRegistry>,
    pub(crate) tx: mpsc::Sender<RuntimeRequest>,
    pub(crate) permissions: PermissionBroker,
    pub(crate) workspace_effects: WorkspaceEffects,
    pub(crate) attachment_cache: Arc<AttachmentCache>,
    pub(crate) delegation: Arc<OnceLock<Delegation>>,
    pub(crate) ready: Arc<Notify>,
    pub(crate) _database_lock: Arc<DatabaseLock>,
}

impl OutboxWorker {
    pub(crate) async fn run(self, mut shutdown: watch::Receiver<()>) {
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
        let result = execute_effect(effect.intent, self.clone()).await;
        if failed_turn.is_some()
            && matches!(
                result,
                Err(RuntimeError::CommandRejected(
                    CommandRejection::GitOperationInFlight | CommandRejection::RevertInFlight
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
                RuntimeError::CommandRejected(
                    CommandRejection::RunAlreadyTerminal | CommandRejection::RunMissing
                )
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
        if let Some(thread_id) = deleted_thread
            && let Err(store_error) = self.store.forget_finished_effects(thread_id).await
        {
            tracing::warn!(%store_error, "failed to forget a deleted thread's effects");
        }
        self.ready.notify_one();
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

async fn execute_effect(effect: EffectIntent, worker: OutboxWorker) -> RuntimeResult<()> {
    match effect {
        EffectIntent::OpenProviderSession { .. } => Ok(()),
        EffectIntent::DeliverUserInput {
            thread_id,
            run_id,
            request_id,
        } => {
            worker
                .deliver_user_input(thread_id, run_id, request_id)
                .await
        }
        EffectIntent::CaptureCheckpoint { thread_id, run_id } => {
            worker.capture_checkpoint(thread_id, run_id).await
        }
        EffectIntent::GenerateThreadTitle {
            thread_id,
            revision,
        } => {
            execute_title_generation(
                thread_id,
                revision,
                worker.store,
                worker.providers,
                worker.tx,
            )
            .await
        }
        EffectIntent::CloseProviderSession {
            thread_id,
            provider_instance_id,
        } => {
            worker
                .close_provider_session(thread_id, provider_instance_id)
                .await
        }
        EffectIntent::PinForkFiles {
            thread_id,
            fork_id,
            project_id,
            folder,
            in_project,
        } => {
            let source = Source {
                thread_id,
                folder: folder.map(Into::into),
            };
            files::pin_fork_files(worker, source, in_project, fork_id, project_id).await
        }
        EffectIntent::DeleteThreadFiles {
            thread_id,
            project_id,
            worktree_path,
            attachment_message_ids,
        } => {
            let deleted = DeletedThread {
                thread_id,
                project_id,
                worktree_path,
                attachment_message_ids,
            };
            let (effects, cache) = (worker.workspace_effects, worker.attachment_cache);
            delete_thread_files(effects, &worker.store, &cache, deleted)
                .await
                .map_err(RuntimeError::Worktree)
        }
        EffectIntent::RevertFiles {
            thread_id,
            checkpoint_id,
        } => {
            reverts::execute(
                thread_id,
                checkpoint_id,
                &worker.store,
                worker.tx,
                &worker.workspace_effects,
            )
            .await
        }
        EffectIntent::RunGitOperation {
            thread_id,
            operation_id,
        } => {
            source_control::execute_git_operation(
                thread_id,
                operation_id,
                worker.store,
                worker.tx,
                &worker.workspace_effects.hosting,
            )
            .await
        }
        EffectIntent::StopSubAgent {
            thread_id,
            run_id,
            item_id: launch,
        } => {
            let target = sub_agents::Target {
                thread_id,
                run_id,
                launch,
            };
            sub_agents::stop(target, &worker.store, &worker.providers, worker.tx).await
        }
        EffectIntent::MessageSubAgent {
            thread_id,
            run_id,
            item_id: launch,
            message_id,
        } => {
            let target = sub_agents::Target {
                thread_id,
                run_id,
                launch,
            };
            sub_agents::message(
                target,
                message_id,
                &worker.store,
                &worker.providers,
                worker.tx,
            )
            .await
        }
        EffectIntent::InterruptProviderTurn { thread_id, run_id } => {
            worker.interrupt_provider_turn(thread_id, run_id).await
        }
        EffectIntent::SteerProviderTurn {
            thread_id,
            run_id,
            target_run_id,
            message_id,
        } => {
            worker
                .steer_provider_turn(thread_id, run_id, target_run_id, message_id)
                .await
        }
        EffectIntent::StartProviderTurn {
            thread_id,
            run_id,
            message_id,
        } => {
            worker
                .start_provider_turn(thread_id, run_id, message_id)
                .await
        }
    }
}

impl OutboxWorker {
    async fn deliver_user_input(
        self,
        thread_id: ThreadId,
        run_id: RunId,
        request_id: RuntimeRequestId,
    ) -> RuntimeResult<()> {
        let OutboxWorker {
            store,
            tx,
            permissions,
            ..
        } = self;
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
}

impl OutboxWorker {
    async fn capture_checkpoint(self, thread_id: ThreadId, run_id: RunId) -> RuntimeResult<()> {
        let OutboxWorker {
            store,
            tx,
            workspace_effects,
            ..
        } = self;
        let state = store.load_thread(thread_id).await?;
        let Some(thread) = state.thread.clone() else {
            return Ok(());
        };
        if !state
            .every_run()
            .any(|run| run.id == run_id && run.started_at.is_some())
        {
            if let Some(snapshots) = workspace_effects.capture() {
                tokio::task::spawn_blocking(move || {
                    snapshots.discard_baseline(&thread.project_id, &thread.id, &run_id)
                })
                .await
                .map_err(|_| RuntimeError::WorkerStopped)?;
            }
            return Ok(());
        }
        let project = store
            .get_project(thread.project_id.clone())
            .await?
            .ok_or(RuntimeError::ProjectMissing)?;
        let Some(capture) =
            turn_snapshots::after_turn(&workspace_effects, &project, &thread, &run_id, state)
                .await?
        else {
            return Ok(());
        };
        submit_checkpoint(tx, thread.id, run_id, capture).await
    }
}

impl OutboxWorker {
    async fn close_provider_session(
        self,
        thread_id: ThreadId,
        provider_instance_id: String,
    ) -> RuntimeResult<()> {
        let OutboxWorker {
            providers,
            delegation,
            ..
        } = self;
        if let Some(delegation) = delegation.get() {
            delegation.revoke(&Holder {
                thread_id: thread_id.clone(),
                agent: provider_instance_id.clone(),
            });
        }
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
}

impl OutboxWorker {
    async fn interrupt_provider_turn(
        self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> RuntimeResult<()> {
        let OutboxWorker {
            store, providers, ..
        } = self;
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
            Err(meridian_provider::ProviderError::NotRegistered(_)) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        provider.interrupt_turn(thread_id, run_id).await?;
        Ok(())
    }
}
