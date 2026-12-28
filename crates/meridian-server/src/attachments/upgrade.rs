use super::AttachmentCache;
use crate::database_lock::DatabaseLock;
use meridian_core::ids::MessageId;
use meridian_store::{AttachmentUpgrade, Store};
use std::sync::Arc;
use tokio::sync::watch;

pub(crate) async fn run(
    store: Store,
    cache: Arc<AttachmentCache>,
    _owner: Arc<DatabaseLock>,
    shutdown: watch::Receiver<()>,
) {
    let mut moved = 0;
    while shutdown.has_changed().is_ok() {
        match store.upgrade_next_attachment().await {
            Ok(AttachmentUpgrade::Moved { mislabeled }) => {
                moved += 1;
                if let Some(message_id) = &mislabeled {
                    warn_mislabeled(message_id);
                }
            }
            Ok(AttachmentUpgrade::Finished { unplaced }) => {
                if unplaced > 0 {
                    tracing::warn!(unplaced, "kept saved attachments whose message is gone");
                }
                if moved > 0 {
                    tracing::info!(moved, "moved saved attachments to shared storage");
                    if let Err(error) = cache.forget(&store, &[]).await {
                        tracing::warn!(%error, "could not remove attachment files nothing uses");
                    }
                }
                return;
            }
            Err(error) => {
                tracing::warn!(%error, moved, "saved attachments will be moved the next time Meridian starts");
                return;
            }
        }
    }
}

pub(crate) fn warn_mislabeled(message_id: &MessageId) {
    tracing::warn!(%message_id, "a saved attachment is not the file its message describes");
}
