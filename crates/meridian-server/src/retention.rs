use crate::actor::{RuntimeRequest, WorkspaceEffects, submit_accepted};
use crate::database_lock::DatabaseLock;
use crate::error::{RuntimeError, RuntimeResult};
use crate::terminal::TerminalService;
use crate::worktree;
use chrono::{DateTime, Utc};
use meridian_core::domain::{Thread, ThreadState};
use meridian_core::ids::CommandId;
use meridian_core::orchestration::{CommandRejection, OrchestrationCommand};
use meridian_store::Store;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};

const RETENTION_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);
const RETENTION_PAGE: usize = 64;

#[derive(Clone)]
pub(crate) struct RetentionSweep {
    pub(crate) store: Store,
    pub(crate) tx: mpsc::Sender<RuntimeRequest>,
    pub(crate) workspace_effects: WorkspaceEffects,
    pub(crate) terminal: TerminalService,
    pub(crate) database: Arc<DatabaseLock>,
}

impl RetentionSweep {
    pub(crate) async fn run(self, mut shutdown: watch::Receiver<()>) {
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
            if let Err(error) = self.expire_snapshots(Utc::now()).await {
                tracing::warn!(%error, "failed to expire old file snapshots");
            }
        }
    }

    pub(crate) async fn expire_snapshots(&self, now: DateTime<Utc>) -> RuntimeResult<()> {
        let Some(checkpoints) = self.workspace_effects.checkpoints.clone() else {
            return Ok(());
        };
        let mut live = HashMap::new();
        for thread in self.store.list_threads().await? {
            let (runs, turns) = self.store.revert_history(thread.id.clone()).await?;
            let mut state = ThreadState {
                runs,
                checkpoints: turns,
                ..ThreadState::default()
            };
            state.settle_rewound();
            live.insert(thread.id, state.kept_snapshots());
        }
        let database = self.database.clone();
        let expired = tokio::task::spawn_blocking(move || {
            let expired = checkpoints.expire(now, &live);
            drop(database);
            expired
        });
        expired
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?
            .map_err(RuntimeError::Snapshots)
    }

    pub(crate) async fn release_orphaned_pins(&self) -> RuntimeResult<()> {
        let Some(worktrees) = self.workspace_effects.worktrees.clone() else {
            return Ok(());
        };
        let folder = worktrees.clone();
        let kept = tokio::task::spawn_blocking(move || worktree::kept_pins(&folder)).await;
        for thread_id in kept.map_err(|_| RuntimeError::WorkerStopped)? {
            if self.store.get_thread(thread_id.clone()).await?.is_some() {
                continue;
            }
            let worktrees = worktrees.clone();
            let released =
                tokio::task::spawn_blocking(move || worktree::release_pin(&worktrees, &thread_id));
            if let Err(error) = released.await.map_err(|_| RuntimeError::WorkerStopped)? {
                tracing::warn!(%error, "failed to drop files a deleted branch left behind");
            }
        }
        Ok(())
    }

    pub(crate) async fn sweep(&self, now: DateTime<Utc>) -> RuntimeResult<usize> {
        self.release_orphaned_pins().await?;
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
