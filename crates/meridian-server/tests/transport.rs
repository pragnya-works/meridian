#[path = "transport/attachment_upgrade.rs"]
mod attachment_upgrade;
#[path = "transport/attachments.rs"]
mod attachments;
#[path = "transport/forks.rs"]
mod forks;
#[path = "transport/large_threads.rs"]
mod large_threads;
#[path = "transport/providers.rs"]
mod providers;
#[path = "transport/terminal.rs"]
mod terminal;

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use meridian_core::domain::{InteractionMode, ModelSelection, RunStatus, RuntimeMode, ThreadState};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::transport::{ServerEnvelope, TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::{Store, StoredEvent};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type TestSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn selection() -> ModelSelection {
    ModelSelection {
        provider_instance_id: "replay".to_owned(),
        model: Some("replay-small".to_owned()),
        options: Default::default(),
    }
}

#[tokio::test]
async fn workspace_file_reads_text_inside_the_workspace_and_rejects_escapes() {
    timeout(Duration::from_secs(60), async {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::create_dir(workspace.path().join("src")).unwrap();
        std::fs::write(workspace.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(workspace.path().join("blob.bin"), [0_u8, 159, 146, 150]).unwrap();
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        std::fs::write(workspace.path().join("shot.png"), png).unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let runtime = Runtime::new(store, ProviderRegistry::default())
            .await
            .unwrap();
        let project_id = ProjectId::new();
        let thread_id = ThreadId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Files".into(),
                workspace_root: workspace.path().display().to_string(),
            })
            .await
            .unwrap();
        runtime
            .create_thread(CreateThreadInput {
                project_id,
                thread_id: thread_id.clone(),
                title: "Read files".into(),
                model_selection: selection(),
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: None,
            })
            .await
            .unwrap();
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
        let read = async |socket: &mut TestSocket, path: &str| {
            socket
                .send(Message::Text(
                    json!({
                        "id": "read", "method": "workspace.file",
                        "params": {"thread_id": thread_id, "path": path},
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
            loop {
                if let ServerEnvelope::Response { id, result, error } = read_envelope(socket).await
                    && id == "read"
                {
                    break (result, error);
                }
            }
        };
        let (result, error) = read(&mut socket, "src/main.rs").await;
        assert_eq!(error, None);
        assert_eq!(
            result,
            Some(json!({"kind": "text", "contents": "fn main() {}\n", "truncated": false}))
        );
        let (result, error) = read(&mut socket, "blob.bin").await;
        assert_eq!(error, None);
        assert_eq!(result, Some(json!({"kind": "not_text"})));
        let (result, error) = read(&mut socket, "shot.png").await;
        assert_eq!(error, None);
        assert_eq!(
            result,
            Some(
                json!({"kind": "image", "media_type": "image/png", "size": png.len(),
                "data": base64::engine::general_purpose::STANDARD.encode(png)})
            )
        );
        let (_, error) = read(&mut socket, "/etc/passwd").await;
        assert!(error.unwrap().message.contains("this thread used"));
        for path in ["../escape.txt", "missing.rs"] {
            let (result, error) = read(&mut socket, path).await;
            assert!(result.is_none(), "{path}");
            assert!(error.is_some(), "{path}");
        }
        socket.close(None).await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .expect("workspace.file deadline");
}

async fn read_envelope(socket: &mut TestSocket) -> ServerEnvelope {
    loop {
        let message = socket
            .next()
            .await
            .expect("socket closed")
            .expect("socket error");
        if let Message::Text(text) = message {
            return serde_json::from_str(&text).expect("invalid server envelope");
        }
    }
}

async fn call(
    socket: &mut TestSocket,
    backlog: &mut Vec<StoredEvent>,
    id: &str,
    method: &str,
    params: Value,
) -> Value {
    socket
        .send(Message::Text(
            json!({ "id": id, "method": method, "params": params })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    loop {
        match read_envelope(socket).await {
            ServerEnvelope::Response {
                id: response_id,
                result,
                error,
            } if response_id == id => {
                assert_eq!(error, None, "RPC method {method} failed");
                return result
                    .unwrap_or_else(|| panic!("successful response missing result for {method}"));
            }
            ServerEnvelope::Response { .. }
            | ServerEnvelope::ResyncRequired
            | ServerEnvelope::TerminalSyncRequired
            | ServerEnvelope::Terminal { .. }
            | ServerEnvelope::ProviderChanged { .. } => {}
            ServerEnvelope::Events { events } => backlog.extend(events),
        }
    }
}

fn backlog_has_run_status(
    backlog: &[StoredEvent],
    run_id: &meridian_core::ids::RunId,
    status: RunStatus,
) -> bool {
    backlog.iter().any(|stored| match &stored.event.kind {
        DomainEventKind::RunUpdated { run } => run.id == *run_id && run.status == status,
        _ => false,
    })
}

#[tokio::test]
async fn authenticated_websocket_executes_a_replay_turn_end_to_end() {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ReplayProvider::default()));
    let runtime = Runtime::new(store, providers).await.unwrap();
    let server = serve(
        runtime,
        TransportConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            auth_token: Some("test-master-token".to_owned()),
        },
    )
    .await
    .unwrap();
    let address = server.local_addr();

    let health = reqwest::get(format!("http://{address}/health"))
        .await
        .unwrap();
    assert_eq!(health.status(), 200);

    assert!(connect_async(format!("ws://{address}/ws")).await.is_err());

    let ticket_response = reqwest::Client::new()
        .post(format!("http://{address}/auth/tickets"))
        .bearer_auth("test-master-token")
        .send()
        .await
        .unwrap();
    assert_eq!(ticket_response.status(), 200);
    let ticket = ticket_response.json::<Value>().await.unwrap()["ticket"]
        .as_str()
        .unwrap()
        .to_owned();

    let url = format!("ws://{address}/ws?ticket={ticket}");
    let (mut socket, _) = connect_async(url).await.unwrap();
    let mut backlog = Vec::new();

    let project_id = ProjectId::new();
    call(
        &mut socket,
        &mut backlog,
        "project-1",
        "project.create",
        serde_json::to_value(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Transport".to_owned(),
            workspace_root: "/tmp/meridian-transport".to_owned(),
        })
        .unwrap(),
    )
    .await;

    let thread_id = ThreadId::new();
    call(
        &mut socket,
        &mut backlog,
        "thread-1",
        "thread.create",
        serde_json::to_value(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Socket turn".to_owned(),
            model_selection: selection(),
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "over the wire".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .unwrap(),
    )
    .await;

    let state_value = call(
        &mut socket,
        &mut backlog,
        "thread-get-1",
        "thread.get",
        json!({ "thread_id": thread_id }),
    )
    .await;
    let state: ThreadState = serde_json::from_value(state_value).unwrap();
    let run_id = state.runs[0].id.clone();

    timeout(Duration::from_secs(60), async {
        loop {
            if backlog_has_run_status(&backlog, &run_id, RunStatus::Completed) {
                return;
            }
            match read_envelope(&mut socket).await {
                ServerEnvelope::Events { events } => backlog.extend(events),
                ServerEnvelope::Response { .. }
                | ServerEnvelope::ResyncRequired
                | ServerEnvelope::TerminalSyncRequired
                | ServerEnvelope::Terminal { .. }
                | ServerEnvelope::ProviderChanged { .. } => {}
            }
        }
    })
    .await
    .expect("timed out waiting for wire replay completion");

    let events = call(
        &mut socket,
        &mut backlog,
        "events-1",
        "events.after",
        json!({ "after_sequence": 0, "limit": 100 }),
    )
    .await;
    assert!(events.as_array().unwrap().len() >= 4);

    let threads = call(
        &mut socket,
        &mut backlog,
        "threads-1",
        "thread.list",
        json!({}),
    )
    .await;
    assert_eq!(threads.as_array().unwrap().len(), 1);

    call(
        &mut socket,
        &mut backlog,
        "rename-1",
        "thread.update",
        json!({ "thread_id": thread_id, "title": "Renamed over the wire", "runtime_mode": "approval-required" }),
    )
    .await;
    call(
        &mut socket,
        &mut backlog,
        "archive-1",
        "thread.archive",
        json!({ "thread_id": thread_id }),
    )
    .await;
    let threads = call(
        &mut socket,
        &mut backlog,
        "threads-2",
        "thread.list",
        json!({}),
    )
    .await;
    let thread = &threads[0];
    assert_eq!(thread["title"], "Renamed over the wire");
    assert_eq!(thread["runtime_mode"], "approval-required");
    assert!(thread["archived_at"].is_string());
    assert!(backlog.iter().any(|stored| matches!(
        &stored.event.kind,
        DomainEventKind::ThreadUpdated { thread } if thread.archived_at.is_some()
    )));

    let deleted = call(
        &mut socket,
        &mut backlog,
        "delete-1",
        "thread.delete",
        json!({ "thread_id": thread_id }),
    )
    .await;
    assert!(deleted["last_sequence"].as_i64().unwrap() > 0);
    let threads = call(
        &mut socket,
        &mut backlog,
        "threads-3",
        "thread.list",
        json!({}),
    )
    .await;
    assert_eq!(threads, json!([]));
    assert!(backlog.iter().any(|stored| {
        stored.event.kind == DomainEventKind::ThreadDeleted && stored.event.thread_id == thread_id
    }));

    socket.close(None).await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn websocket_reports_unknown_methods_and_invalid_params() {
    let store = Store::open_in_memory().await.unwrap();
    let runtime = Runtime::new(store, ProviderRegistry::default())
        .await
        .unwrap();
    let server = serve(
        runtime,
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

    socket
        .send(Message::Text(
            json!({"id":"bad-1","method":"missing.method","params":{}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    match read_envelope(&mut socket).await {
        ServerEnvelope::Response { error, .. } => {
            assert_eq!(error.unwrap().code, -32601);
        }
        other => panic!("expected error response, got {other:?}"),
    }

    socket
        .send(Message::Text(
            json!({"id":"bad-2","method":"thread.get","params":{"thread_id":"bad"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    match read_envelope(&mut socket).await {
        ServerEnvelope::Response { error, .. } => {
            assert_eq!(error.unwrap().code, -32602);
        }
        other => panic!("expected error response, got {other:?}"),
    }

    server.shutdown().await.unwrap();
}
