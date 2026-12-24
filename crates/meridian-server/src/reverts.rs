use crate::Runtime;
use crate::actor::{RuntimeRequest, WorkspaceEffects, submit_command};
use crate::checkpoint::CheckpointStore;
use crate::checkpoint::revert::{Applied, Workspace};
use crate::error::{RuntimeError, RuntimeResult};
use crate::input::AcceptedCommand;
use crate::turn_snapshots::thread_folder;
use chrono::Utc;
use meridian_core::domain::{Checkpoint, Thread, ThreadState};
use meridian_core::ids::{CheckpointId, CommandId, ThreadId};
use meridian_core::orchestration::{CommandRejection, OrchestrationCommand, Orchestrator};
use meridian_core::revert::{
    FileRevert, KeptFile, RepositorySnapshot, RevertPreview, RevertResult, RevertStatus,
};
use meridian_store::Store;
use tokio::sync::{mpsc, oneshot};

type Found = (Vec<RepositorySnapshot>, Vec<KeptFile>);

impl Runtime {
    pub async fn preview_revert(
        &self,
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
    ) -> RuntimeResult<RevertPreview> {
        let state = self.store.load_thread(thread_id.clone()).await?;
        let request = OrchestrationCommand::CheckpointRevertRequest {
            command_id: CommandId::new(),
            thread_id,
            checkpoint_id: checkpoint_id.clone(),
            plan: String::new(),
        };
        Orchestrator::decide(&state, &request, Utc::now())?;
        let turns = turns_from(&state, &checkpoint_id);
        Files::of(
            &self.store,
            snapshots(&self.workspace_effects)?,
            state.thread,
        )
        .await?
        .run(move |store, workspace| store.preview_revert(workspace, &turns))
        .await
    }

    pub async fn revert_files(
        &self,
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
        plan: String,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::CheckpointRevertRequest {
            command_id: CommandId::new(),
            thread_id,
            checkpoint_id,
            plan,
        })
        .await
    }

    pub async fn undo_revert(
        &self,
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::CheckpointRevertUndo {
            command_id: CommandId::new(),
            thread_id,
            checkpoint_id,
        })
        .await
    }
}

fn turns_from(state: &ThreadState, start: &CheckpointId) -> Vec<Checkpoint> {
    let first = state
        .checkpoints
        .iter()
        .find(|checkpoint| checkpoint.id == *start)
        .map_or(u32::MAX, |checkpoint| checkpoint.ordinal);
    let mut turns = state
        .checkpoints
        .iter()
        .filter(|checkpoint| checkpoint.ordinal >= first)
        .cloned()
        .collect::<Vec<_>>();
    turns.sort_by_key(|checkpoint| checkpoint.ordinal);
    turns
}

fn snapshots(effects: &WorkspaceEffects) -> RuntimeResult<CheckpointStore> {
    effects.capture().ok_or_else(|| {
        RuntimeError::Revert(
            "File snapshots are turned off, so a revert could not be undone.".to_owned(),
        )
    })
}

struct Files {
    store: CheckpointStore,
    thread: Thread,
    root: String,
}

impl Files {
    async fn of(
        store: &Store,
        snapshots: CheckpointStore,
        thread: Option<Thread>,
    ) -> RuntimeResult<Self> {
        let thread = thread.ok_or(CommandRejection::ThreadMissing)?;
        let project = store
            .get_project(thread.project_id.clone())
            .await?
            .ok_or(RuntimeError::ProjectMissing)?;
        Ok(Self {
            store: snapshots,
            root: thread_folder(&project, &thread),
            thread,
        })
    }

    async fn run<T: Send + 'static>(
        self,
        work: impl FnOnce(&CheckpointStore, Workspace<'_>) -> Result<T, String> + Send + 'static,
    ) -> RuntimeResult<T> {
        tokio::task::spawn_blocking(move || {
            let workspace = Workspace {
                project_id: &self.thread.project_id,
                thread_id: &self.thread.id,
                root: &self.root,
            };
            work(&self.store, workspace)
        })
        .await
        .map_err(|_| RuntimeError::WorkerStopped)?
        .map_err(RuntimeError::Revert)
    }
}

pub(crate) async fn execute(
    thread_id: ThreadId,
    checkpoint_id: CheckpointId,
    store: &Store,
    tx: mpsc::Sender<RuntimeRequest>,
    effects: &WorkspaceEffects,
) -> RuntimeResult<()> {
    let state = store.load_thread(thread_id.clone()).await?;
    let Some(revert) = state
        .checkpoints
        .iter()
        .find(|checkpoint| checkpoint.id == checkpoint_id)
        .and_then(|checkpoint| checkpoint.revert.clone())
        .filter(|revert| revert.status.is_running())
    else {
        return Ok(());
    };
    let changed = change_files(state, &checkpoint_id, revert, store, tx.clone(), effects).await;
    let result = match changed {
        Ok(Applied { files, kept }) => RevertResult::Finished { files, kept },
        Err(error) => RevertResult::Failed {
            message: error.to_string(),
        },
    };
    let settled = OrchestrationCommand::CheckpointRevertSettled {
        command_id: CommandId::new(),
        thread_id,
        checkpoint_id,
        result,
    };
    match submit_command(tx, settled).await {
        Err(RuntimeError::CommandRejected(CommandRejection::ThreadMissing)) => Ok(()),
        result => result,
    }
}

async fn change_files(
    state: ThreadState,
    checkpoint_id: &CheckpointId,
    revert: FileRevert,
    store: &Store,
    tx: mpsc::Sender<RuntimeRequest>,
    effects: &WorkspaceEffects,
) -> RuntimeResult<Applied> {
    let turns = turns_from(&state, checkpoint_id);
    if !revert.repositories.is_empty() {
        let recorded = effects.checkpoints.clone().ok_or_else(|| {
            RuntimeError::Revert("The snapshots of these turns are no longer there.".to_owned())
        })?;
        let start = turns
            .into_iter()
            .next()
            .ok_or(CommandRejection::CheckpointMissing)?;
        let files = Files::of(store, recorded, state.thread).await?;
        return files
            .run(move |store, workspace| match revert.status {
                RevertStatus::Undoing => store.undo_revert(workspace, &start, &revert.repositories),
                _ => store
                    .resume_revert(workspace, &start, &revert.repositories)
                    .map_err(|error| {
                        format!("The revert was interrupted and could not go on. {error}")
                    }),
            })
            .await;
    }
    let files = Files::of(store, snapshots(effects)?, state.thread).await?;
    let (found_tx, found) = oneshot::channel::<Found>();
    let (stored, stored_rx) = oneshot::channel();
    let thread_id = files.thread.id.clone();
    let changes = files.run(move |store, workspace| {
        store.revert(workspace, &turns, &revert.plan, |repositories, kept| {
            let stopped = || "Meridian is shutting down.".to_owned();
            found_tx
                .send((repositories.to_vec(), kept.to_vec()))
                .map_err(|_| stopped())?;
            stored_rx.blocking_recv().unwrap_or_else(|_| Err(stopped()))
        })
    });
    let record = async {
        let Ok((repositories, kept)) = found.await else {
            return;
        };
        let started = OrchestrationCommand::CheckpointRevertStarted {
            command_id: CommandId::new(),
            thread_id,
            checkpoint_id: checkpoint_id.clone(),
            repositories,
            kept,
        };
        let result = submit_command(tx, started).await;
        let _ = stored.send(result.map_err(|error| error.to_string()));
    };
    tokio::join!(changes, record).0
}
