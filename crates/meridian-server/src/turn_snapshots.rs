//! Takes the snapshots around a turn, off the async workers.

use super::{RuntimeError, RuntimeResult, WorkspaceEffects};
use crate::checkpoint::evidence::Evidence;
use crate::checkpoint::{CheckpointStore, Turn};
use meridian_core::domain::{Project, Thread, TurnItem};
use meridian_core::ids::RunId;
use meridian_core::orchestration::CheckpointCapture;
use std::path::Path;

/// Records the thread's folder, and the repositories its agent may go to,
/// before the turn can change them. A failure does not stop the turn; its
/// snapshot reports it.
pub(super) async fn before_turn(
    effects: &WorkspaceEffects,
    project: &Project,
    thread: &Thread,
    run_id: &RunId,
    items: Vec<TurnItem>,
) {
    let baseline = take(effects, project, thread, run_id, move |store, turn| {
        let evidence = Evidence::of_thread(&items, Path::new(turn.workspace_root));
        store.capture_baseline(&Turn {
            evidence: &evidence,
            ..turn
        })
    });
    if let Ok(Some(capture)) = baseline.await
        && let Some(error) = capture.error
    {
        tracing::warn!(%error, "failed to capture pre-turn checkpoint baseline");
    }
}

/// What the turn changed. None when snapshots are off.
pub(super) async fn after_turn(
    effects: &WorkspaceEffects,
    project: &Project,
    thread: &Thread,
    run_id: &RunId,
    items: Vec<TurnItem>,
) -> RuntimeResult<Option<CheckpointCapture>> {
    let run = run_id.clone();
    take(effects, project, thread, run_id, move |store, turn| {
        let evidence = Evidence::of_turn(&items, &run, Path::new(turn.workspace_root));
        store.capture(&Turn {
            evidence: &evidence,
            ..turn
        })
    })
    .await
}

/// The folder the thread's agent works in.
pub(super) fn thread_folder(project: &Project, thread: &Thread) -> String {
    thread
        .worktree_path
        .clone()
        .unwrap_or_else(|| project.workspace_root.clone())
}

async fn take(
    effects: &WorkspaceEffects,
    project: &Project,
    thread: &Thread,
    run_id: &RunId,
    capture: impl FnOnce(&CheckpointStore, Turn<'_>) -> CheckpointCapture + Send + 'static,
) -> RuntimeResult<Option<CheckpointCapture>> {
    let Some(store) = effects.capture() else {
        return Ok(None);
    };
    let workspace = thread_folder(project, thread);
    let managed = effects.worktrees.clone();
    let (project_id, thread_id) = (thread.project_id.clone(), thread.id.clone());
    let run_id = run_id.clone();
    tokio::task::spawn_blocking(move || {
        let turn = Turn {
            project_id: &project_id,
            workspace_root: &workspace,
            thread_id: &thread_id,
            run_id: &run_id,
            evidence: &Evidence::default(),
            managed_worktrees: managed.as_deref(),
        };
        capture(&store, turn)
    })
    .await
    .map(Some)
    .map_err(|_| RuntimeError::WorkerStopped)
}
