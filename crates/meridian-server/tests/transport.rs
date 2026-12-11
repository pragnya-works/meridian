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

#[cfg(unix)]
#[tokio::test]
async fn custom_model_probe_validates_both_apis_without_saving() {
    use axum::extract::OriginalUri;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::{Json, Router};
    use meridian_server::custom_models::{
        ApiKey, CustomModelEdit, CustomModelSettings, ModelProtocol,
    };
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
                let input = CustomModelEdit {
                    settings: CustomModelSettings {
                        model: model.into(),
                        protocol,
                        endpoint: endpoint.clone(),
                        ..CustomModelSettings::default()
                    },
                    api_key: if use_key {
                        ApiKey::Entered(key.clone())
                    } else {
                        ApiKey::Keyless
                    },
                    ..CustomModelEdit::default()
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
        // Edits name a saved model, and malformed settings are not echoed.
        for (params, expected) in [
            (
                serde_json::to_value(CustomModelEdit {
                    id: "missing-model".into(),
                    settings: CustomModelSettings {
                        name: "Missing".into(),
                        model: "vendor/model".into(),
                        endpoint: endpoint.clone(),
                        context_tokens: 32768,
                        output_tokens: 4096,
                        ..CustomModelSettings::default()
                    },
                    api_key: ApiKey::Entered(key.clone()),
                })
                .unwrap(),
                "not saved",
            ),
            (
                json!({"id": "missing-model", "api_key": {"entered": key}}),
                "Invalid custom-model settings.",
            ),
        ] {
            socket.send(Message::Text(json!({
                "id": "edit", "method": "provider.updateCustomModel", "params": params,
            }).to_string().into())).await.unwrap();
            let ServerEnvelope::Response { result, error, .. } = read_envelope(&mut socket).await else {
                panic!("expected edit response");
            };
            assert!(result.is_none());
            let message = error.unwrap().message;
            assert!(!message.contains(&key));
            assert!(message.contains(expected), "{message}");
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

#[tokio::test]
async fn attachment_rpc_rejects_bad_batches_and_commits_a_full_batch_once() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use meridian_server::attachments::{MAX_FILE_BYTES, MAX_FILES, MAX_MESSAGE_BYTES};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    timeout(Duration::from_secs(20), async {
        let store = Store::open_in_memory().await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(ReplayProvider::default()));
        let runtime = Runtime::new(store.clone(), providers).await.unwrap();
        let project_id = ProjectId::new();
        let thread_id = ThreadId::new();
        let limit_thread_id = ThreadId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Attachments".into(),
                workspace_root: std::env::temp_dir().display().to_string(),
            })
            .await
            .unwrap();
        for (thread_id, title) in [
            (thread_id.clone(), "Upload validation"),
            (limit_thread_id.clone(), "Upload size limit"),
        ] {
            runtime
                .create_thread(CreateThreadInput {
                    project_id: project_id.clone(),
                    thread_id,
                    title: title.into(),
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
        }
        let server = serve(
            runtime.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("test-token".into()),
            },
        )
        .await
        .unwrap();
        let mut request = format!("ws://{}/ws", server.local_addr())
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("authorization", "Bearer test-token".parse().unwrap());
        let (mut socket, _) = connect_async(request).await.unwrap();
        let send = |thread_id: &ThreadId, message_id: &str, id: &str, files: Value| {
            let params = json!({"id":id,"method":"message.dispatch-with-attachments","params":{
                "thread_id":thread_id, "message_id":message_id, "text":"", "attachments":files,
            }});
            Message::Text(params.to_string().into())
        };
        let reply = async |socket: &mut TestSocket, expected_id: &str| {
            loop {
                if let ServerEnvelope::Response { id, result, error } = read_envelope(socket).await
                    && id == expected_id
                {
                    break (result, error);
                }
            }
        };
        let upload =
            |name: &str, data: &[u8]| json!({"name":name,"data_base64":STANDARD.encode(data)});
        for (files, reason) in [
            (
                json!([upload("../secret.txt", b"test")]),
                "plain file names",
            ),
            (json!([upload("clip.MP4", b"test")]), "Video"),
            (
                json!([upload("renamed.txt", b"RIFF\x10\x00\x00\x00AVI LIST")]),
                "Video",
            ),
            (json!([{"name":"bad.bin","data_base64":"%%%"}]), "base64"),
            (json!(vec![upload("empty", b""); MAX_FILES + 1]), "Up to 8"),
        ] {
            socket
                .send(send(&thread_id, "msg_attachment-test", "bad", files))
                .await
                .unwrap();
            let (result, error) = reply(&mut socket, "bad").await;
            assert!(result.is_none());
            assert!(error.unwrap().message.contains(reason), "{reason}");
        }
        assert!(
            runtime
                .load_thread(thread_id.clone())
                .await
                .unwrap()
                .messages
                .is_empty()
        );

        let first = b"first small payload";
        let second = b"second small payload";
        let batch = || json!([upload("first.bin", first), upload("second.bin", second)]);
        for (id, duplicate) in [("accepted", false), ("retry", true)] {
            socket
                .send(send(&thread_id, "msg_attachment-test", id, batch()))
                .await
                .unwrap();
            let (result, error) = reply(&mut socket, id).await;
            assert_eq!(error, None);
            assert_eq!(result.unwrap()["duplicate"], duplicate);
        }
        socket
            .send(send(
                &thread_id,
                "msg_attachment-test",
                "conflict",
                json!([upload("first.bin", b"changed")]),
            ))
            .await
            .unwrap();
        let (_, error) = reply(&mut socket, "conflict").await;
        assert!(
            error
                .unwrap()
                .message
                .contains("message ID is already in use")
        );
        let message_id = MessageId::parse("msg_attachment-test").unwrap();
        assert_eq!(
            store.attachment_bytes(message_id.clone(), 0).await.unwrap(),
            first
        );
        assert_eq!(store.attachment_bytes(message_id, 1).await.unwrap(), second);
        let base = format!(
            "http://{}/attachments?message_id=msg_attachment-test",
            server.local_addr()
        );
        let http = reqwest::Client::new();
        let request = |index| http.get(format!("{base}&index={index}"));
        assert_eq!(request(0).send().await.unwrap().status(), 401);
        assert_eq!(
            request(2)
                .bearer_auth("test-token")
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        let response = request(0).bearer_auth("test-token").send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(
            response.headers()["content-type"],
            "application/octet-stream"
        );
        assert_eq!(response.bytes().await.unwrap().as_ref(), first);
        assert_eq!(runtime.load_thread(thread_id).await.unwrap().runs.len(), 1);

        let rest_len = MAX_MESSAGE_BYTES - MAX_FILE_BYTES;
        let large = vec![0; MAX_FILE_BYTES];
        let rest = vec![0; rest_len];
        socket
            .send(send(
                &limit_thread_id,
                "msg_attachment-limit",
                "limit",
                json!([
                    {"name":"limit-first.bin","data_base64":STANDARD.encode(&large)},
                    {"name":"limit-second.bin","data_base64":STANDARD.encode(&rest)},
                ]),
            ))
            .await
            .unwrap();
        let (result, error) = reply(&mut socket, "limit").await;
        assert_eq!(error, None);
        assert_eq!(result.unwrap()["duplicate"], false);
        let limit_message_id = MessageId::parse("msg_attachment-limit").unwrap();
        for (index, expected) in [(0, &large), (1, &rest)] {
            let bytes = store
                .attachment_bytes(limit_message_id.clone(), index)
                .await
                .unwrap();
            assert_eq!(&bytes, expected);
        }
        assert_eq!(
            runtime
                .load_thread(limit_thread_id)
                .await
                .unwrap()
                .runs
                .len(),
            1
        );
        let events = serde_json::to_string(&runtime.events_after(0, 100).await.unwrap()).unwrap();
        assert!(!events.contains("data_base64"));
        assert!(events.len() < 64 * 1024);
        socket.close(None).await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .expect("attachment RPC deadline");
}

#[tokio::test]
async fn workspace_file_reads_text_inside_the_workspace_and_rejects_escapes() {
    timeout(Duration::from_secs(20), async {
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
        // The thread never used this file, so its absolute path is refused.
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

    timeout(Duration::from_secs(5), async {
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

/// A provider whose catalog changes when the test says so.
#[derive(Default)]
struct ChangingProvider {
    changes: std::sync::Mutex<Option<meridian_provider::ProviderChanges>>,
}

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for ChangingProvider {
    fn instance_id(&self) -> &str {
        "changing"
    }

    async fn start_turn(
        &self,
        _request: meridian_provider::ProviderTurnRequest,
        _events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        Err(meridian_provider::ProviderError::Runtime("unused".into()))
    }

    fn watch_changes(&self, changes: meridian_provider::ProviderChanges) {
        *self.changes.lock().unwrap() = Some(changes);
    }
}

#[tokio::test]
async fn websocket_clients_hear_when_a_provider_catalog_changes() {
    let provider = Arc::new(ChangingProvider::default());
    let mut providers = ProviderRegistry::default();
    providers.register(provider.clone());
    let runtime = Runtime::new(Store::open_in_memory().await.unwrap(), providers)
        .await
        .unwrap();
    let token = uuid::Uuid::new_v4().to_string();
    let server = serve(
        runtime,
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
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let (mut socket, _) = connect_async(format!(
        "ws://{address}/ws?ticket={}",
        ticket["ticket"].as_str().unwrap()
    ))
    .await
    .unwrap();
    // A reply means the connection is listening for changes.
    call(
        &mut socket,
        &mut Vec::new(),
        "list",
        "provider.list",
        json!({}),
    )
    .await;

    provider.changes.lock().unwrap().as_ref().unwrap().notify();
    let changed = timeout(Duration::from_secs(5), async {
        loop {
            if let ServerEnvelope::ProviderChanged {
                provider_instance_id,
            } = read_envelope(&mut socket).await
            {
                return provider_instance_id;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(changed, "changing");
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn authenticated_websocket_drives_a_terminal_end_to_end() {
    timeout(Duration::from_secs(8), async {
        let store = Store::open_in_memory().await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(ReplayProvider::default()));
        let runtime = Runtime::new(store, providers).await.unwrap();
        let server = serve(
            runtime,
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("terminal-test-token".to_owned()),
            },
        )
        .await
        .unwrap();
        let address = server.local_addr();
        let ticket = reqwest::Client::new()
            .post(format!("http://{address}/auth/tickets"))
            .bearer_auth("terminal-test-token")
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["ticket"]
            .as_str()
            .unwrap()
            .to_owned();
        let (mut socket, _) = connect_async(format!("ws://{address}/ws?ticket={ticket}"))
            .await
            .unwrap();
        let mut backlog = Vec::new();
        let workspace = tempfile::tempdir().unwrap();
        let project_id = ProjectId::new();
        call(
            &mut socket,
            &mut backlog,
            "terminal-project",
            "project.create",
            serde_json::to_value(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Terminal transport".to_owned(),
                workspace_root: workspace.path().to_string_lossy().into_owned(),
            })
            .unwrap(),
        )
        .await;
        let thread_id = ThreadId::new();
        call(
            &mut socket,
            &mut backlog,
            "terminal-thread",
            "thread.create",
            serde_json::to_value(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Terminal".to_owned(),
                model_selection: selection(),
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: None,
            })
            .unwrap(),
        )
        .await;

        let snapshot = call(
            &mut socket,
            &mut backlog,
            "terminal-open",
            "terminal.open",
            json!({ "thread_id": thread_id, "rows": 24, "cols": 80 }),
        )
        .await;
        assert_eq!(snapshot["running"], json!(true));

        let marker = "wire-terminal-proof";
        let command = format!("printf '{marker}\\n'\n");
        socket
            .send(Message::Text(
                json!({
                    "id": "terminal-input",
                    "method": "terminal.input",
                    "params": {
                        "thread_id": thread_id,
                        "data": base64::engine::general_purpose::STANDARD.encode(command),
                    },
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        let mut output = String::new();
        let mut input_acknowledged = false;
        while !output.contains(marker) || !input_acknowledged {
            match read_envelope(&mut socket).await {
                ServerEnvelope::Terminal {
                    event: meridian_server::terminal::TerminalEvent::Output { data, .. },
                } => {
                    output.push_str(&String::from_utf8_lossy(
                        &base64::engine::general_purpose::STANDARD
                            .decode(data)
                            .unwrap(),
                    ));
                }
                ServerEnvelope::Response { id, error, .. } if id == "terminal-input" => {
                    assert_eq!(error, None);
                    input_acknowledged = true;
                }
                _ => {}
            }
        }
        assert!(output.contains(marker));

        call(
            &mut socket,
            &mut backlog,
            "terminal-resize",
            "terminal.resize",
            json!({ "thread_id": thread_id, "rows": 30, "cols": 100 }),
        )
        .await;
        call(
            &mut socket,
            &mut backlog,
            "terminal-close",
            "terminal.close",
            json!({ "thread_id": thread_id }),
        )
        .await;
        socket.close(None).await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .expect("terminal websocket deadline");
}
