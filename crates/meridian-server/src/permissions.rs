use async_trait::async_trait;
use meridian_core::domain::PermissionDecision;
use meridian_core::ids::RuntimeRequestId;
use meridian_core::user_input::Answers;
use meridian_provider::{PermissionHandler, PermissionRequest};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

#[derive(Debug)]
pub(super) enum PermissionSlot {
    Waiting(oneshot::Sender<PermissionDecision>),
    Resolved(PermissionDecision),
}

#[derive(Clone, Debug, Default)]
pub struct PermissionBroker {
    pub(super) slots: Arc<Mutex<HashMap<String, PermissionSlot>>>,
    inputs: Arc<Mutex<HashMap<RuntimeRequestId, InputSlot>>>,
}

#[derive(Debug)]
struct InputSlot {
    pub(super) tx: oneshot::Sender<Option<Answers>>,
    pub(super) response: Option<Option<Answers>>,
}

impl PermissionBroker {
    pub(super) fn stage_input(&self, id: &RuntimeRequestId, answers: Option<Answers>) -> bool {
        let mut slots = self.inputs.lock().expect("input broker poisoned");
        let Some(slot) = slots.get_mut(id).filter(|slot| !slot.tx.is_closed()) else {
            return false;
        };
        slot.response = Some(answers);
        true
    }

    pub(super) fn deliver_input(&self, id: &RuntimeRequestId) -> bool {
        self.inputs
            .lock()
            .expect("input broker poisoned")
            .remove(id)
            .and_then(|slot| slot.response.map(|response| slot.tx.send(response).is_ok()))
            .unwrap_or(false)
    }

    fn clear_input(&self, id: &RuntimeRequestId) {
        self.inputs
            .lock()
            .expect("input broker poisoned")
            .remove(id);
    }

    pub(super) fn unstage_input(&self, id: &RuntimeRequestId) {
        if let Some(slot) = self
            .inputs
            .lock()
            .expect("input broker poisoned")
            .get_mut(id)
        {
            slot.response = None;
        }
    }

    pub(super) fn register(&self, key: &str) -> oneshot::Receiver<PermissionDecision> {
        let (tx, rx) = oneshot::channel();
        let mut slots = self.slots.lock().expect("permission broker poisoned");
        match slots.remove(key) {
            Some(PermissionSlot::Resolved(decision)) => {
                let _ = tx.send(decision);
            }
            _ => {
                slots.insert(key.to_owned(), PermissionSlot::Waiting(tx));
            }
        }
        rx
    }

    pub fn resolve(&self, key: &str, decision: PermissionDecision) {
        let mut slots = self.slots.lock().expect("permission broker poisoned");
        match slots.remove(key) {
            Some(PermissionSlot::Waiting(tx)) => {
                let _ = tx.send(decision);
            }
            _ => {
                slots.insert(key.to_owned(), PermissionSlot::Resolved(decision));
            }
        }
    }

    pub(super) fn abandon(&self, key: &str) {
        let mut slots = self.slots.lock().expect("permission broker poisoned");
        if matches!(slots.get(key), Some(PermissionSlot::Waiting(_))) {
            slots.remove(key);
        }
    }

    pub fn pending_count(&self) -> usize {
        self.slots.lock().expect("permission broker poisoned").len()
    }
}

struct WaiterGuard<'a> {
    pub(super) broker: &'a PermissionBroker,
    pub(super) key: String,
}

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        self.broker.abandon(&self.key);
    }
}

#[async_trait]
impl PermissionHandler for PermissionBroker {
    async fn request_permission(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, meridian_provider::ProviderError> {
        let key = request.request_id.to_string();
        let rx = self.register(&key);
        let _guard = WaiterGuard { broker: self, key };
        rx.await.map_err(|_| {
            meridian_provider::ProviderError::Runtime(
                "permission waiter closed before resolution".to_owned(),
            )
        })
    }

    fn register_user_input(&self, id: &RuntimeRequestId) -> oneshot::Receiver<Option<Answers>> {
        let (tx, rx) = oneshot::channel();
        self.inputs
            .lock()
            .expect("input broker poisoned")
            .insert(id.clone(), InputSlot { tx, response: None });
        rx
    }

    fn abandon_user_input(&self, id: &RuntimeRequestId) {
        self.clear_input(id);
    }
}
