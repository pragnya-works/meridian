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

#[cfg(unix)]
#[tokio::test]
async fn custom_model_probe_validates_both_apis_without_saving() {
    use axum::extract::OriginalUri;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::{Json, Router};
    use meridian_server::custom_models::{CustomModelInput, ModelProtocol};
    use tokio::net::TcpListener;

    timeout(Duration::from_secs(5), async {
        let key = uuid::Uuid::new_v4().to_string();
        let expected_key = key.clone();
        let app = Router::new().route(
            "/v1/{*operation}",
            axum::routing::post(
                move |OriginalUri(uri): OriginalUri, headers: HeaderMap, Json(body): Json<Value>| {
                    let key = expected_key.clone();
                    async move {
                        let openai = uri.path() == "/v1/chat/completions";
                        let authorized = if openai {
                            headers.get("authorization").and_then(|v| v.to_str().ok())
                                == Some(&format!("Bearer {key}"))
                        } else {
                            assert_eq!(uri.path(), "/v1/messages");
                            assert_eq!(headers["anthropic-version"], "2023-06-01");
                            headers.get("x-api-key").and_then(|v| v.to_str().ok()) == Some(&key)
                        };
                        assert_eq!(body["messages"], json!([{"role": "user", "content": "Reply with OK."}]));
                        assert_eq!(body["stream"], false);
                        if !authorized {
                            return (StatusCode::UNAUTHORIZED, key).into_response();
                        }
                        match body["model"].as_str().unwrap() {
                            "missing" => return StatusCode::NOT_FOUND.into_response(),
                            "malformed" => return Json(json!({"ready": true})).into_response(),
                            "vendor/model" => {}
                            _ => panic!("unexpected model for test"),
                        }
                        if openai && body.get("max_completion_tokens").is_some() {
                            assert_eq!(body["max_completion_tokens"], 64);
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({"error": {"param": "max_completion_tokens"}})),
                            ).into_response();
                        }
                        assert_eq!(body["max_tokens"], 64);
                        Json(if openai {
                            json!({"choices": [{"message": {"role": "assistant", "content": "OK"}}]})
                        } else {
                            json!({"type": "message", "role": "assistant", "content": [{"type": "text", "text": "OK"}]})
                        }).into_response()
                    }
                },
            ),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let upstream = tokio::spawn(axum::serve(listener, app).into_future());
        let data = tempfile::tempdir().unwrap();
        let runtime = Runtime::with_workspace(
            Store::open_in_memory().await.unwrap(),
            ProviderRegistry::default(),
            data.path().into(),
            false,
        )
        .await
        .unwrap();
        let token = uuid::Uuid::new_v4().to_string();
        let server = serve(
            runtime.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some(token.clone()),
            },
        )
        .await
        .unwrap();
        let address = server.local_addr();
        let ticket = reqwest::Client::new()
            .post(format!("http://{address}/auth/tickets"))
            .bearer_auth(token)
            .send().await.unwrap().error_for_status().unwrap()
            .json::<Value>().await.unwrap();
        let (mut socket, _) = connect_async(format!(
            "ws://{address}/ws?ticket={}",
            ticket["ticket"].as_str().unwrap()
        ))
        .await
        .unwrap();
        for protocol in [ModelProtocol::OpenAi, ModelProtocol::Anthropic] {
            for (model, use_key, expected_error) in [
                ("vendor/model", true, None),
                ("vendor/model", false, Some("rejected the API key")),
                ("missing", true, Some("was not found")),
                ("malformed", true, Some("selected API format")),
            ] {
                let input = CustomModelInput {
                    model: model.into(),
                    protocol,
                    endpoint: endpoint.clone(),
                    api_key: if use_key { key.clone() } else { String::new() },
                    ..CustomModelInput::default()
                };
                socket.send(Message::Text(json!({
                    "id": "probe", "method": "provider.testCustomModel", "params": input,
                }).to_string().into())).await.unwrap();
                let ServerEnvelope::Response { result, error, .. } = read_envelope(&mut socket).await else {
                    panic!("expected probe response");
                };
                if let Some(expected) = expected_error {
                    assert!(result.is_none());
                    let message = error.unwrap().message;
                    assert!(!message.contains(&key));
                    assert!(message.contains(expected), "{message}");
                } else {
                    assert_eq!(error, None);
                    assert_eq!(result, Some(json!(true)));
                }
            }
        }
        assert!(runtime.providers().is_empty());
        assert!(!data.path().join("custom-models.json").exists());
        socket.close(None).await.unwrap();
        server.shutdown().await.unwrap();
        upstream.abort();
    })
    .await
    .expect("connection probe did not settle");
}

fn selection() -> ModelSelection {
    ModelSelection {
        provider_instance_id: "replay".to_owned(),
        model: Some("replay-small".to_owned()),
        options: Default::default(),
    }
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
                return result.expect("successful response missing result");
            }
            ServerEnvelope::Response { .. } | ServerEnvelope::ResyncRequired => {}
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

    timeout(Duration::from_secs(5), async {
        loop {
            if backlog_has_run_status(&backlog, &run_id, RunStatus::Completed) {
                return;
            }
            match read_envelope(&mut socket).await {
                ServerEnvelope::Events { events } => backlog.extend(events),
                ServerEnvelope::Response { .. } | ServerEnvelope::ResyncRequired => {}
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

#[tokio::test]
async fn provider_list_and_models_describe_registered_providers() {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ReplayProvider::default()));
    let runtime = Runtime::new(store, providers).await.unwrap();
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
    let mut backlog = Vec::new();

    let listed = call(&mut socket, &mut backlog, "1", "provider.list", json!({})).await;
    assert_eq!(listed[0]["instance_id"], "replay");
    assert_eq!(listed[0]["display_name"], "Replay (offline)");
    assert_eq!(listed[0]["capabilities"]["interrupt"], true);

    let models = call(
        &mut socket,
        &mut backlog,
        "2",
        "provider.models",
        json!({ "provider_instance_id": "replay" }),
    )
    .await;
    assert_eq!(
        models,
        json!([{ "id": "replay-small", "name": "Replay small", "is_default": false }])
    );

    socket
        .send(Message::Text(
            json!({"id":"3","method":"provider.models","params":{"provider_instance_id":"ghost"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let error = loop {
        if let ServerEnvelope::Response { id, error, .. } = read_envelope(&mut socket).await
            && id == "3"
        {
            break error.expect("unknown provider must fail");
        }
    };
    assert!(error.message.contains("ghost"));
    server.shutdown().await.unwrap();
}
