use meridian_core::ids::ThreadId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::OwnedMutexGuard;

type Slot<T> = Arc<tokio::sync::Mutex<Option<T>>>;

pub(crate) struct Slots<T>(Mutex<HashMap<ThreadId, Slot<T>>>);

impl<T> Default for Slots<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Clone> Slots<T> {
    pub async fn open(&self, thread_id: &ThreadId) -> OwnedMutexGuard<Option<T>> {
        let slot = self.slots().entry(thread_id.clone()).or_default().clone();
        slot.lock_owned().await
    }

    pub async fn get(&self, thread_id: &ThreadId) -> Option<T> {
        let slot = self.slots().get(thread_id)?.clone();
        slot.lock().await.clone()
    }

    pub async fn remove(&self, thread_id: &ThreadId) -> Option<T> {
        let slot = self.slots().get(thread_id)?.clone();
        let session = slot.lock().await.take();
        let mut slots = self.slots();
        if Arc::strong_count(&slot) == 2 {
            slots.remove(thread_id);
        }
        session
    }

    pub fn is_empty(&self) -> bool {
        self.slots().is_empty()
    }

    fn slots(&self) -> MutexGuard<'_, HashMap<ThreadId, Slot<T>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
