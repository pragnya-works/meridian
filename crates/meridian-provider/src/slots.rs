//! What an adapter keeps for each thread: its agent's session.

use meridian_core::ids::ThreadId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::OwnedMutexGuard;

/// A thread's session, and the lock held while it is opened or closed, so
/// there is at most one.
type Slot<T> = Arc<tokio::sync::Mutex<Option<T>>>;

/// One lock a thread: opening a session takes as long as the agent takes to
/// start or reload, which must not hold up any other thread.
pub(crate) struct Slots<T>(Mutex<HashMap<ThreadId, Slot<T>>>);

impl<T> Default for Slots<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Clone> Slots<T> {
    /// The thread's session, held until the guard drops.
    pub async fn open(&self, thread_id: &ThreadId) -> OwnedMutexGuard<Option<T>> {
        let slot = self.slots().entry(thread_id.clone()).or_default().clone();
        slot.lock_owned().await
    }

    /// The thread's session, once any change to it is over.
    pub async fn get(&self, thread_id: &ThreadId) -> Option<T> {
        let slot = self.slots().get(thread_id)?.clone();
        slot.lock().await.clone()
    }

    /// Takes the thread's session away.
    pub async fn remove(&self, thread_id: &ThreadId) -> Option<T> {
        let slot = self.slots().get(thread_id)?.clone();
        let session = slot.lock().await.take();
        let mut slots = self.slots();
        // The map and this call: nobody is about to open one.
        if Arc::strong_count(&slot) == 2 {
            slots.remove(thread_id);
        }
        session
    }

    /// Whether no thread has a session, or is about to.
    pub fn is_empty(&self) -> bool {
        self.slots().is_empty()
    }

    fn slots(&self) -> MutexGuard<'_, HashMap<ThreadId, Slot<T>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
