//! A runtime with one thread, driven as a client drives it: for the tests that
//! start an agent process and stop or message its sub-agents.

use futures_util::{SinkExt, StreamExt};
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode, ThreadState, TurnItem};
use meridian_core::ids::{MessageId, ProjectId, ThreadId, TurnItemId};
use meridian_provider::{ProviderDriver, ProviderRegistry};
use meridian_server::transport::{ServerEnvelope, TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime};
use meridian_store::Store;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

const TOKEN: &str = "sub-agent-test-token";

/// Runs `work` as one run of the app, then quits it: every task is dropped and
/// the agent killed.
pub fn run<T>(work: impl std::future::Future<Output = T>) -> T {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let result = tokio.block_on(work);
    tokio.shutdown_timeout(Duration::from_secs(5));
    result
}

pub async fn launch(data: &Path, provider: Arc<dyn ProviderDriver>) -> Runtime {
    let mut providers = ProviderRegistry::default();
    providers.register(provider);
    let store = Store::open(data.join("state.sqlite")).await.unwrap();
    Runtime::new(store, providers).await.unwrap()
}

pub struct App {
    /// Kept for as long as the runtime uses it.
    #[allow(dead_code, reason = "only the Codex test restarts the app on it")]
    pub data: tempfile::TempDir,
    pub runtime: Runtime,
    pub thread_id: ThreadId,
}

impl App {
    /// A thread of `provider` in a runtime with its database on disk.
    pub async fn new(provider: Arc<dyn ProviderDriver>) -> Self {
        Self::in_mode(provider, RuntimeMode::FullAccess).await
    }

    pub async fn in_mode(provider: Arc<dyn ProviderDriver>, mode: RuntimeMode) -> Self {
        let data = tempfile::tempdir().unwrap();
        let instance = provider.instance_id().to_owned();
        let runtime = launch(data.path(), provider).await;
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Project".into(),
                workspace_root: data.path().display().to_string(),
            })
            .await
            .unwrap();
        let thread_id = ThreadId::new();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Work".into(),
                model_selection: ModelSelection {
                    provider_instance_id: instance,
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: mode,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: None,
            })
            .await
            .unwrap();
        Self {
            data,
            runtime,
            thread_id,
        }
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

    pub async fn load(&self) -> ThreadState {
        self.runtime
            .load_thread(self.thread_id.clone())
            .await
            .unwrap()
    }

    /// Waits for the committed state to satisfy `done`.
    pub async fn wait(&self, done: impl Fn(&ThreadState) -> bool) -> ThreadState {
        let mut events = self.runtime.subscribe_events();
        let settled = timeout(Duration::from_secs(30), async {
            loop {
                let state = self.load().await;
                if done(&state) {
                    return state;
                }
                events.recv().await.unwrap();
            }
        });
        match settled.await {
            Ok(state) => state,
            Err(_) => panic!("timed out with {:#?}", self.load().await),
        }
    }

    /// Waits for the call titled `title` and returns its id.
    pub async fn call_shown(&self, title: &str) -> TurnItemId {
        let state = self.wait(|state| find(state, title).is_some()).await;
        find(&state, title).unwrap().id.clone()
    }

    pub async fn finished(&self) -> ThreadState {
        let done = |state: &ThreadState| state.runs.iter().all(|run| run.status.is_terminal());
        self.wait(done).await
    }

    /// Calls the API over its WebSocket.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let config = TransportConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            auth_token: Some(TOKEN.into()),
        };
        let server = serve(self.runtime.clone(), config).await.unwrap();
        let mut request = format!("ws://{}/ws", server.local_addr())
            .into_client_request()
            .unwrap();
        let bearer = format!("Bearer {TOKEN}").parse().unwrap();
        request.headers_mut().insert("authorization", bearer);
        let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let request = json!({"id": method, "method": method, "params": params});
        let request = Message::Text(request.to_string().into());
        socket.send(request).await.unwrap();
        timeout(Duration::from_secs(20), async {
            loop {
                let Message::Text(text) = socket.next().await.unwrap().unwrap() else {
                    continue;
                };
                if let ServerEnvelope::Response { id, result, error } =
                    serde_json::from_str(&text).unwrap()
                    && id == method
                {
                    return match error {
                        Some(error) => Err(error.message),
                        None => Ok(result.unwrap_or_default()),
                    };
                }
            }
        })
        .await
        .unwrap()
    }

    pub async fn stop(&self, launch: &TurnItemId) -> Result<Value, String> {
        let params = json!({"thread_id": self.thread_id, "item_id": launch});
        self.call("sub-agent.stop", params).await
    }

    pub async fn tell(
        &self,
        launch: &TurnItemId,
        id: &TurnItemId,
        text: &str,
    ) -> Result<Value, String> {
        let params = json!({"thread_id": self.thread_id, "item_id": launch,
                            "message_id": id, "text": text});
        self.call("sub-agent.message", params).await
    }
}

pub fn find<'a>(state: &'a ThreadState, title: &str) -> Option<&'a TurnItem> {
    let mut items = state.turn_items.iter();
    items.find(|item| item.title.as_deref() == Some(title))
}

pub fn item<'a>(state: &'a ThreadState, id: &TurnItemId) -> &'a TurnItem {
    let mut items = state.turn_items.iter();
    items.find(|item| item.id == *id).unwrap()
}

/// What the agent said it received from the client.
pub fn reply(state: &ThreadState) -> Vec<Value> {
    let text = &state.messages.last().unwrap().text;
    serde_json::from_str(text).unwrap_or_else(|_| panic!("not a list: {text}"))
}
