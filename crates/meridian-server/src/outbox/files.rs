use crate::actor::WorkspaceEffects;
use crate::attachments::AttachmentCache;
use crate::worktree;
use meridian_core::ids::{MessageId, ProjectId, ThreadId};

pub(super) fn delete_thread_files(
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
