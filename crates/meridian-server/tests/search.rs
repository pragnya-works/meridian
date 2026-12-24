//! Searching message text over a real socket and a database on disk.

use futures_util::{SinkExt, StreamExt};
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode, TurnItemKind};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::MessageInput;
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::search::MAX_MATCHES;
use meridian_server::transport::{ServerEnvelope, TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::{MessageMatches, Store};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// The reply to `method`, or the code of its error.
async fn call(socket: &mut Socket, method: &str, params: Value) -> Result<Value, i64> {
    let request = json!({"id": method, "method": method, "params": params});
    socket
        .send(Message::Text(request.to_string().into()))
        .await
        .unwrap();
    loop {
        let Message::Text(text) = socket.next().await.unwrap().unwrap() else {
            continue;
        };
        if let ServerEnvelope::Response { id, result, error } = serde_json::from_str(&text).unwrap()
            && id == method
        {
            return match error {
                Some(error) => Err(error.code),
                None => Ok(result.unwrap()),
            };
        }
    }
}

async fn search(socket: &mut Socket, params: Value) -> MessageMatches {
    let reply = call(socket, "message.search", params).await.unwrap();
    serde_json::from_value(reply).unwrap()
}

#[tokio::test]
async fn a_client_searches_what_was_said() {
    timeout(Duration::from_secs(30), async {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(data.path().join("state.sqlite")).await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(ReplayProvider::default()));
        let runtime = Runtime::new(store, providers).await.unwrap();
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Project".into(),
                workspace_root: data.path().display().to_string(),
            })
            .await
            .unwrap();
        let mut finished = runtime.subscribe_events();
        let mut threads = Vec::new();
        for index in 0..=MAX_MATCHES {
            let thread_id = ThreadId::new();
            runtime
                .create_thread(CreateThreadInput {
                    project_id: project_id.clone(),
                    thread_id: thread_id.clone(),
                    title: "Untitled".into(),
                    model_selection: ModelSelection {
                        provider_instance_id: "replay".into(),
                        model: None,
                        options: Default::default(),
                    },
                    runtime_mode: RuntimeMode::FullAccess,
                    interaction_mode: InteractionMode::Default,
                    branch: None,
                    worktree_path: None,
                    worktree_isolation: false,
                    initial_message: Some(MessageInput {
                        message_id: MessageId::new(),
                        text: format!("Zebra crossing number {index}"),
                        attachments: vec![],
                        output_schema: None,
                    }),
                })
                .await
                .unwrap();
            threads.push(thread_id);
        }
        // Every reply is in once no run is open.
        for thread_id in &threads {
            loop {
                let state = runtime.load_thread(thread_id.clone()).await.unwrap();
                if state.runs.iter().all(|run| run.completed_at.is_some()) {
                    break;
                }
                // Lagging behind is fine: the state is read again.
                let _ = finished.recv().await;
            }
        }
        let server = serve(
            runtime.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: None,
            },
        )
        .await
        .unwrap();
        let (mut socket, _) = connect_async(format!("ws://{}/ws", server.local_addr()))
            .await
            .unwrap();

        let found = search(&mut socket, json!({"query": "  ZEBRA number "})).await;
        assert_eq!(found.matches.len(), 20);
        assert!(found.more);
        let found = search(&mut socket, json!({"query": "zebra", "limit": 1000})).await;
        assert_eq!(found.matches.len(), MAX_MATCHES);
        assert!(found.more);
        let found = search(&mut socket, json!({"query": "zebra", "limit": 0})).await;
        assert_eq!(found.matches.len(), 1);

        let state = runtime.load_thread(threads[7].clone()).await.unwrap();
        let reply = state
            .turn_items
            .iter()
            .find(|item| item.kind == TurnItemKind::AssistantMessage)
            .and_then(|item| item.text.clone())
            .unwrap();
        let word = reply
            .split_whitespace()
            .max_by_key(|word| word.len())
            .unwrap();
        let found = search(&mut socket, json!({"query": word, "limit": 50})).await;
        assert!(
            !found.matches.is_empty(),
            "nothing said by an agent is found"
        );

        for query in ["", " \n ", "no such thing"] {
            let found = search(&mut socket, json!({"query": query})).await;
            assert_eq!(found, MessageMatches::default(), "{query:?}");
        }
        for params in [
            json!({}),
            json!({"query": 3}),
            json!({"query": "zebra", "limit": -1}),
            json!({"query": "é".repeat(129)}),
        ] {
            let error = call(&mut socket, "message.search", params.clone()).await;
            assert_eq!(error, Err(-32602), "{params}");
        }
        let exactly = "é".repeat(128);
        assert!(
            search(&mut socket, json!({"query": exactly}))
                .await
                .matches
                .is_empty()
        );
        // The socket still serves after all of that.
        call(&mut socket, "thread.list", json!({})).await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}
