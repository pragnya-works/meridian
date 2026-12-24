use crate::app::App;
use meridian_core::domain::{RuntimeMode, ThreadState, TurnItem};
use meridian_core::ids::{MessageId, TurnItemId};
use meridian_provider::ProviderDriver;
use meridian_server::DispatchMessageInput;
use serde_json::Value;
use std::sync::Arc;
use tokio::time::Duration;

pub fn run<T>(work: impl std::future::Future<Output = T>) -> T {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let result = tokio.block_on(work);
    tokio.shutdown_timeout(Duration::from_secs(5));
    result
}

impl App {
    pub async fn new(provider: Arc<dyn ProviderDriver>) -> Self {
        Self::in_mode(provider, RuntimeMode::FullAccess).await
    }

    pub async fn play(&self, script: Value) {
        self.runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: self.thread_id.clone(),
                message_id: MessageId::new(),
                text: format!("script:{script}"),
            })
            .await
            .unwrap();
    }

    pub async fn call_shown(&self, title: &str) -> TurnItemId {
        let state = self.wait(|state| find(state, title).is_some()).await;
        find(&state, title).unwrap().id.clone()
    }
}

pub fn find<'a>(state: &'a ThreadState, title: &str) -> Option<&'a TurnItem> {
    let mut items = state.turn_items.iter();
    items.find(|item| item.title.as_deref() == Some(title))
}

pub fn reply(state: &ThreadState) -> Vec<Value> {
    let text = &state.messages.last().unwrap().text;
    serde_json::from_str(text).unwrap_or_else(|_| panic!("not a list: {text}"))
}
