//! Hourly deletion of threads whose archive retention ended.

use crate::terminal::TerminalService;
use crate::{
    RuntimeError, RuntimeRequest, RuntimeResult, WorkspaceEffects, submit_accepted, worktree,
};
use chrono::{DateTime, Utc};
use meridian_core::domain::Thread;
use meridian_core::ids::CommandId;
use meridian_core::orchestration::{CommandRejection, OrchestrationCommand};
use meridian_store::Store;
use std::time::Duration;
use tokio::sync::{mpsc, watch};

const RETENTION_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);
const RETENTION_PAGE: usize = 64;

/// Deletes archived threads once their retention ends, through the same
/// command path as a manual delete.
#[derive(Clone)]
pub(crate) struct RetentionSweep {
    pub(crate) store: Store,
    pub(crate) tx: mpsc::Sender<RuntimeRequest>,
    pub(crate) workspace_effects: WorkspaceEffects,
    pub(crate) terminal: TerminalService,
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
        }
    }

    pub(crate) async fn sweep(&self, now: DateTime<Utc>) -> RuntimeResult<usize> {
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
