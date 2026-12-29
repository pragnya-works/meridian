use super::OutboxWorker;
use crate::actor::{RuntimeRequest, submit_command};
use crate::error::{RuntimeError, RuntimeResult};
use crate::turn_events::{TurnOrigin, coalesce, provider_event_command};
use crate::worktree::{self, Files, PreparedWorktree};
use crate::{turn_context, turn_snapshots};
use meridian_core::domain::{ForkOrigin, RunStatus};
use meridian_core::ids::{CommandId, MessageId, RunId, ThreadId};
use meridian_core::orchestration::{CommandRejection, OrchestrationCommand, TerminalRunStatus};
use meridian_provider::{ProviderEvent, ProviderTurnRequest};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

impl OutboxWorker {
    pub(super) async fn start_provider_turn(
        self,
        thread_id: ThreadId,
        run_id: RunId,
        message_id: MessageId,
    ) -> RuntimeResult<()> {
        let OutboxWorker {
            store,
            providers,
            tx,
            permissions,
            workspace_effects,
            attachment_cache,
            delegation,
            ..
        } = self;
        let state = store.load_thread(thread_id.clone()).await?;
        let mut run = state
            .every_run()
            .find(|run| run.id == run_id)
            .cloned()
            .ok_or(RuntimeError::RunMissing)?;
        if run.status.is_terminal() {
            return Ok(());
        }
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
        let state = Arc::new(store.load_thread(thread_id.clone()).await?);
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
        let ran = state.own_started_runs().any(|run| run.id != run_id);
        if thread.worktree_isolation && thread.worktree_path.is_none() {
            let Some(root) = workspace_effects.worktrees.clone() else {
                return Err(RuntimeError::Worktree(
                    "worktree isolation requires a configured data directory".to_owned(),
                ));
            };
            let files = starting_files(thread.forked_from.as_ref(), ran);
            let workspace = project.workspace_root.clone();
            let prepare_thread = thread_id.clone();
            let prepared = tokio::task::spawn_blocking(move || {
                worktree::prepare(&workspace, &prepare_thread, &root, files)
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
        if (ran || thread.worktree_path.is_some())
            && let Some(root) = workspace_effects.worktrees.clone()
        {
            release_copy(root, thread_id.clone()).await;
        }
        let history = Arc::clone(&state);
        turn_snapshots::before_turn(&workspace_effects, &project, &thread, &run_id, history).await;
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
        let driver = match delegation.get() {
            Some(delegation) => delegation.wrap(Arc::clone(&provider)),
            None => Arc::clone(&provider),
        };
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
                let mut started = false;
                loop {
                    let event = match carry.take() {
                        Some(event) => event,
                        None => match provider_rx.recv().await {
                            Some(event) => event,
                            None => break,
                        },
                    };
                    if !started {
                        match &event {
                            ProviderEvent::TurnStarted { .. } => started = true,
                            ProviderEvent::TurnFinished { status, .. }
                                if *status != TerminalRunStatus::Completed => {}
                            _ => {
                                started = true;
                                if submit_command(
                                    tx.clone(),
                                    OrchestrationCommand::ProviderTurnStarted {
                                        command_id: CommandId::new(),
                                        thread_id: thread_id.clone(),
                                        run_id: run_id.clone(),
                                    },
                                )
                                .await
                                .is_err()
                                {
                                    break;
                                }
                            }
                        }
                    }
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

async fn release_copy(worktrees: PathBuf, thread_id: ThreadId) {
    let released =
        tokio::task::spawn_blocking(move || worktree::release_pin(&worktrees, &thread_id)).await;
    if let Ok(Err(error)) = released {
        tracing::warn!(%error, "failed to drop the files a branch started from");
    }
}

fn starting_files(origin: Option<&ForkOrigin>, ran: bool) -> Files {
    match origin {
        _ if ran => Files::Worked,
        Some(origin) if origin.own_worktree => Files::Pinned,
        Some(_) => Files::Project,
        None => Files::Committed,
    }
}
