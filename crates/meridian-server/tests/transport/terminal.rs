use super::{call, read_envelope, selection};
use base64::Engine;
use futures_util::SinkExt;
use meridian_core::domain::{InteractionMode, RuntimeMode};
use meridian_core::ids::{ProjectId, ThreadId};
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::transport::{ServerEnvelope, TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
async fn authenticated_websocket_drives_a_terminal_end_to_end() {
    timeout(Duration::from_secs(60), async {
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
