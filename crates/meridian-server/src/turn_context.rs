//! Assembles what a provider needs to continue a thread's conversation.

use crate::attachments::AttachmentCache;
use meridian_core::domain::{MessageRole, ThreadState};
use meridian_core::handoff::{Conversation, MessageFiles, conversation};
use meridian_core::ids::{MessageId, RunId};
use meridian_store::Store;

/// The newest earlier messages whose files are put back on disk for a new
/// session to read.
const MESSAGES_WITH_FILES: usize = 8;

pub(crate) async fn conversation_for(
    state: &ThreadState,
    run_id: &RunId,
    prompt_id: &MessageId,
    provider_instance_id: &str,
    cwd: &str,
    attachment_cache: &AttachmentCache,
    store: &Store,
) -> Conversation {
    let mut files = MessageFiles::new();
    let earlier = state.messages.iter().rev().filter(|message| {
        message.role == MessageRole::User
            && message.id != *prompt_id
            && !message.attachments.is_empty()
    });
    for message in earlier.take(MESSAGES_WITH_FILES) {
        // An unreadable old file is named without a path rather than
        // stopping the turn.
        match attachment_cache.materialize(store, message).await {
            Ok(attachments) => {
                let paths = attachments.into_iter().map(|file| file.path).collect();
                files.insert(message.id.clone(), paths);
            }
            Err(error) => tracing::warn!(%error, "an earlier attachment is unavailable"),
        }
    }
    conversation(state, run_id, provider_instance_id, cwd, &files)
}
