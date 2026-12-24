//! The approvals a turn waits for.

use crate::{
    PermissionHandler, PermissionRequest, ProviderError, ProviderEvent, ProviderTurnRequest,
};
use meridian_acp::AcpClient;
use meridian_core::domain::{PermissionDecision, ProviderRequestKind};
use meridian_core::ids::{RunId, RuntimeRequestId, ThreadId, TurnItemId};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::{mpsc, watch};

/// What the agent wants to do.
pub(crate) struct Approval {
    /// The launch of the sub-agent that asks.
    pub parent_item_id: Option<TurnItemId>,
    pub kind: ProviderRequestKind,
    pub prompt: String,
    pub payload: Value,
}

/// The requests whose answer has not reached the agent, by the id the agent
/// gave them. One that already has its answer can no longer be withdrawn, so
/// it holds `None`.
type Open = HashMap<String, Option<Asked>>;

struct Asked {
    request_id: RuntimeRequestId,
    /// The launch of the sub-agent that asks.
    parent_item_id: Option<TurnItemId>,
}

pub(crate) struct Approvals {
    thread_id: ThreadId,
    run_id: RunId,
    handler: Arc<dyn PermissionHandler>,
    events: mpsc::Sender<ProviderEvent>,
    cancel: watch::Receiver<bool>,
    open: Arc<Mutex<Open>>,
}

impl Approvals {
    pub fn new(
        request: &ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
        cancel: watch::Receiver<bool>,
    ) -> Self {
        Self {
            thread_id: request.thread.id.clone(),
            run_id: request.run.id.clone(),
            handler: request.permission_handler.clone(),
            events,
            cancel,
            open: Arc::default(),
        }
    }

    /// Whether nothing waits for the user.
    pub fn is_empty(&self) -> bool {
        lock(&self.open).is_empty()
    }

    /// Asks the user. An answer can take minutes, so the agent gets it, as
    /// `reply` encodes it, while the turn goes on.
    pub async fn ask(
        &self,
        client: &AcpClient,
        id: Value,
        approval: Approval,
        reply: impl FnOnce(&PermissionDecision) -> Value + Send + 'static,
    ) -> Result<(), ProviderError> {
        let Approval {
            parent_item_id,
            kind,
            prompt,
            payload,
        } = approval;
        let request_id = RuntimeRequestId::new();
        let key = id.to_string();
        let asked = Asked {
            request_id: request_id.clone(),
            parent_item_id: parent_item_id.clone(),
        };
        lock(&self.open).insert(key.clone(), Some(asked));
        self.emit(ProviderEvent::PermissionRequested {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            request_id: request_id.clone(),
            parent_item_id,
            kind: kind.clone(),
            prompt: prompt.clone(),
            payload: Some(payload.clone()),
        })
        .await?;

        let permission = PermissionRequest {
            request_id,
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            kind,
            prompt,
            payload: Some(payload),
        };
        let handler = self.handler.clone();
        let client = client.clone();
        let mut cancel = self.cancel.clone();
        let open = self.open.clone();
        tokio::spawn(async move {
            let decision = tokio::select! {
                decision = handler.request_permission(permission) => {
                    decision.unwrap_or(PermissionDecision::Cancel)
                }
                _ = cancel.wait_for(|cancelled| *cancelled) => PermissionDecision::Cancel,
            };
            lock(&open).insert(key.clone(), None);
            if let Err(error) = client.respond(id, reply(&decision)).await {
                tracing::warn!(%error, "failed to answer an approval request");
            }
            lock(&open).remove(&key);
        });
        Ok(())
    }

    /// Takes back a request that the agent no longer waits on, such as one of
    /// a sub-agent that was closed. Agents also report the ones they got an
    /// answer to.
    pub async fn withdraw(&self, id: &Value) -> Result<(), ProviderError> {
        let withdrawn = lock(&self.open)
            .get_mut(&id.to_string())
            .and_then(Option::take);
        match withdrawn {
            Some(asked) => self.withdrawn(asked).await,
            None => Ok(()),
        }
    }

    /// Takes back what the sub-agent behind `launch` asked, for an agent that
    /// ends it without saying so.
    pub async fn withdraw_below(&self, launch: &TurnItemId) -> Result<(), ProviderError> {
        let asked = lock(&self.open)
            .values_mut()
            .filter_map(|asked| asked.take_if(|a| a.parent_item_id.as_ref() == Some(launch)))
            .collect::<Vec<_>>();
        for asked in asked {
            self.withdrawn(asked).await?;
        }
        Ok(())
    }

    async fn withdrawn(&self, asked: Asked) -> Result<(), ProviderError> {
        self.emit(ProviderEvent::PermissionWithdrawn {
            thread_id: self.thread_id.clone(),
            request_id: asked.request_id,
        })
        .await
    }

    async fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.events
            .send(event)
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }
}

fn lock(open: &Mutex<Open>) -> MutexGuard<'_, Open> {
    open.lock().unwrap_or_else(PoisonError::into_inner)
}
