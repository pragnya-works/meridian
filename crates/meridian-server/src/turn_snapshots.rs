use super::actor::WorkspaceEffects;
use super::error::{RuntimeError, RuntimeResult};
use crate::checkpoint::evidence::Evidence;
use crate::checkpoint::{CheckpointStore, Turn};
use meridian_core::domain::{Project, Thread, ThreadState};
use meridian_core::ids::RunId;
use meridian_core::orchestration::CheckpointCapture;
use std::path::Path;
use std::sync::Arc;

pub(super) async fn before_turn(
    effects: &WorkspaceEffects,
    project: &Project,
    thread: &Thread,
    run_id: &RunId,
    state: Arc<ThreadState>,
) {
    let baseline = take(effects, project, thread, run_id, move |store, turn| {
        let evidence = Evidence::of_thread(state.own_items(), Path::new(turn.workspace_root));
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

pub(super) async fn after_turn(
    effects: &WorkspaceEffects,
    project: &Project,
    thread: &Thread,
    run_id: &RunId,
    state: ThreadState,
) -> RuntimeResult<Option<CheckpointCapture>> {
    let run = run_id.clone();
    take(effects, project, thread, run_id, move |store, turn| {
        let evidence = Evidence::of_turn(state.own_items(), &run, Path::new(turn.workspace_root));
        store.capture(&Turn {
            evidence: &evidence,
            ..turn
        })
    })
    .await
}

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
