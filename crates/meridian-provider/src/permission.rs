use super::ProviderError;
use async_trait::async_trait;
use meridian_core::domain::{PermissionDecision, ProviderRequestKind};
use meridian_core::ids::{RunId, RuntimeRequestId, ThreadId};
use meridian_core::user_input::Answers;
use serde::{Deserialize, Serialize};
use std::fmt::Debug;
use tokio::sync::oneshot;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PermissionRequest {
    pub request_id: RuntimeRequestId,
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub kind: ProviderRequestKind,
    pub prompt: String,
    pub payload: Option<serde_json::Value>,
}

#[async_trait]
pub trait PermissionHandler: Send + Sync + Debug {
    async fn request_permission(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, ProviderError>;

    fn register_user_input(&self, _id: &RuntimeRequestId) -> oneshot::Receiver<Option<Answers>> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(None);
        rx
    }

    fn abandon_user_input(&self, _id: &RuntimeRequestId) {}
}

#[derive(Clone, Debug, Default)]
pub struct AutoPermissionHandler;

#[async_trait]
impl PermissionHandler for AutoPermissionHandler {
    async fn request_permission(
        &self,
        _request: PermissionRequest,
    ) -> Result<PermissionDecision, ProviderError> {
        Ok(PermissionDecision::Accept)
    }
}
