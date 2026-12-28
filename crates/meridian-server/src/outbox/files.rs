use crate::actor::WorkspaceEffects;
use crate::attachments::AttachmentCache;
use crate::worktree;
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_store::Store;
use std::collections::BTreeSet;

pub(super) struct DeletedThread {
    pub(super) thread_id: ThreadId,
    pub(super) project_id: ProjectId,
    pub(super) worktree_path: Option<String>,
    pub(super) attachment_message_ids: Vec<MessageId>,
    pub(super) attachment_hashes: BTreeSet<String>,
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
        attachment_hashes,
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
    .map_err(|error| error.to_string())?;
    let forgotten = attachment_cache.forget(store, &attachment_message_ids, attachment_hashes);
    if let Err(error) = forgotten.await {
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
