//! Runs what decisions asked for: provider turns, snapshots, Git operations and
//! cleanup. Each effect is durable, so one that a stopped host left running is
//! claimed again when it starts.

use crate::attachments::AttachmentCache;
use crate::database_lock::DatabaseLock;
use crate::delegation::Delegation;
use crate::turn_events::{TurnOrigin, coalesce, provider_event_command};
use crate::worktree::PreparedWorktree;
use crate::{
    PermissionBroker, RuntimeError, RuntimeRequest, RuntimeResult, WorkspaceEffects, reverts,
    source_control, sub_agents, submit_command, turn_context, turn_snapshots, worktree,
};
use meridian_core::domain::RunStatus;
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::{
    CheckpointCapture, CommandRejection, EffectIntent, OrchestrationCommand, SteerOutcome,
    TerminalRunStatus,
};
use meridian_core::title::{title_context, title_generation_due, title_prompt};
use meridian_core::user_input::InputStatus;
use meridian_provider::{
    IsolatedPrompt, OutputLimit, ProviderRegistry, ProviderTurnRequest, SteerDelivery,
};
use meridian_store::{OutboxEffect, Store};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::{Notify, Semaphore, mpsc, oneshot, watch};

/// Title generation starts coding agents outside their normal turn path.
/// Keep the host-wide concurrency tiny; the jobs are rare and asynchronous.
static TITLE_GENERATION_SLOTS: Semaphore = Semaphore::const_new(2);
const TITLE_PROVIDER_TIMEOUT: Duration = Duration::from_secs(30);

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
        // A commit or a revert was accepted after this turn was claimed but
        // before it left the queue. The turn goes back unrun, and the claim
        // rules hold it until that settles; that effect's completion wakes
        // the worker again.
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
        && let Err(error) = checkpoints.delete_thread(project_id, thread_id, worktree_path)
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

async fn execute_effect(effect: EffectIntent, worker: OutboxWorker) -> RuntimeResult<()> {
    let OutboxWorker {
        store,
        providers,
        tx,
        permissions,
        workspace_effects,
        attachment_cache,
        delegation,
        ..
    } = worker;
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
            let state = store.load_thread(thread_id).await?;
            // A thread deleted since the turn ended has nothing to record.
            let Some(thread) = state.thread else {
                return Ok(());
            };
            let project = store
                .get_project(thread.project_id.clone())
                .await?
                .ok_or(RuntimeError::ProjectMissing)?;
            let items = state.turn_items;
            let Some(capture) =
                turn_snapshots::after_turn(&workspace_effects, &project, &thread, &run_id, items)
                    .await?
            else {
                return Ok(());
            };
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
        EffectIntent::RevertFiles {
            thread_id,
            checkpoint_id,
        } => reverts::execute(thread_id, checkpoint_id, &store, tx, &workspace_effects).await,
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
            sub_agents::stop(target, &store, &providers, tx).await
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
            sub_agents::message(target, message_id, &store, &providers, tx).await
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
            let mut thread = state.thread.clone().ok_or(RuntimeError::ProjectMissing)?;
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
            let items = state.turn_items.clone();
            turn_snapshots::before_turn(&workspace_effects, &project, &thread, &run_id, items)
                .await;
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
            // What runs this turn: the provider, with Meridian's sub-agents
            // on top when the app offers them.
            let driver = match delegation.get() {
                Some(delegation) => delegation.wrap(Arc::clone(&provider)),
                None => Arc::clone(&provider),
            };
            // Bound before the next await. A disable that lands while
            // attachments are prepared, or while the turn is running, removes
            // the driver from the registry. Interrupt and steer still find
            // this Arc. A new turn calls `get` and cannot start on it.
            let lease = providers.bind_turn(run_id.clone(), Arc::clone(&driver));
            let turn_provider = driver;
            let turn_instance_id = provider_instance_id.clone();
            let conversation_instance_id = provider_instance_id.clone();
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
                let conversation = turn_context::conversation_for(
                    &state,
                    &run_id,
                    &prompt.id,
                    &conversation_instance_id,
                    &workspace_root,
                    &attachment_cache,
                    &store,
                )
                .await;
                let origin = TurnOrigin {
                    provider_instance_id: turn_instance_id,
                    cwd: workspace_root.clone(),
                };
                let request = ProviderTurnRequest {
                    conversation,
                    thread,
                    run,
                    prompt,
                    attachments,
                    workspace_root,
                    permission_handler: Arc::new(permissions),
                    tool_servers: Vec::new(),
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
                        let Some(command) = provider_event_command(event, &origin) else {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::{self, CheckpointStore};
    use crate::{RuntimeActor, attachments, hosting};
    use async_trait::async_trait;
    use chrono::Utc;
    use meridian_core::domain::{InteractionMode, ModelSelection, Project, RuntimeMode};
    use meridian_core::orchestration::MessageInput;
    use meridian_provider::{ProviderDescriptor, ProviderEvent};
    use tokio::sync::broadcast;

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
            let capture = checkpoints.capture(&checkpoint::Turn {
                project_id: &project,
                workspace_root: repo.to_str().unwrap(),
                thread_id: thread,
                run_id: &RunId::new(),
                evidence: &Default::default(),
                managed_worktrees: None,
            });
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
            delegation: Arc::default(),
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
