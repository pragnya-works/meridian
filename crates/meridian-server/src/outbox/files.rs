use super::OutboxWorker;
use crate::actor::WorkspaceEffects;
use crate::attachments::AttachmentCache;
use crate::error::{RuntimeError, RuntimeResult};
use crate::worktree::{self, Source};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_store::Store;
use std::path::{Path, PathBuf};

pub(super) struct DeletedThread {
    pub(super) thread_id: ThreadId,
    pub(super) project_id: ProjectId,
    pub(super) worktree_path: Option<String>,
    pub(super) attachment_message_ids: Vec<MessageId>,
}

pub(super) async fn delete_thread_files(
    workspace_effects: WorkspaceEffects,
    store: &Store,
    attachment_cache: &AttachmentCache,
    deleted: DeletedThread,
) -> Result<(), String> {
    let DeletedThread {
        thread_id,
        project_id,
        worktree_path,
        attachment_message_ids,
    } = deleted;
    let thread = thread_id.clone();
    let mut failures = tokio::task::spawn_blocking(move || {
        delete_workspace(
            &workspace_effects,
            &thread,
            &project_id,
            worktree_path.as_deref(),
        )
    })
    .await
    .unwrap_or_else(|error| vec![format!("worktree and checkpoints: {error}")]);
    if let Err(error) = attachment_cache
        .forget(store, &attachment_message_ids)
        .await
    {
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

fn delete_workspace(
    workspace_effects: &WorkspaceEffects,
    thread_id: &ThreadId,
    project_id: &ProjectId,
    worktree_path: Option<&str>,
) -> Vec<String> {
    let mut failures = vec![];
    if let Some(worktrees) = &workspace_effects.worktrees
        && let Err(error) = worktree::release_pin(worktrees, thread_id)
    {
        failures.push(format!("branch copy: {error}"));
    }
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
    failures
}

pub(super) async fn pin_fork_files(
    worker: OutboxWorker,
    mut source: Source,
    in_project: bool,
    fork_id: ThreadId,
    project_id: ProjectId,
) -> RuntimeResult<()> {
    let Some(worktrees) = worker.workspace_effects.worktrees.clone() else {
        return Ok(());
    };
    let Some(project) = worker.store.get_project(project_id).await? else {
        return Ok(());
    };
    if in_project {
        source.folder = Some(PathBuf::from(&project.workspace_root));
    }
    let (folder, fork) = (worktrees.clone(), fork_id.clone());
    let pinned = tokio::task::spawn_blocking(move || {
        let root = Path::new(&project.workspace_root);
        worktree::pin(root, &folder, &source, &fork)
    })
    .await
    .unwrap_or_else(|_| Err("Meridian ran into a problem while copying them".into()));
    let Err(reason) = pinned else {
        return Ok(());
    };
    let refused = reason.clone();
    let recorded =
        tokio::task::spawn_blocking(move || worktree::refuse_pin(&worktrees, &fork_id, &refused));
    let recorded = recorded.await;
    if let Err(error) = recorded.unwrap_or_else(|error| Err(error.to_string())) {
        tracing::warn!(%error, "failed to record why a branch has no files");
    }
    Err(RuntimeError::Worktree(reason))
}
