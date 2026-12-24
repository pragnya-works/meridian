//! End-to-end coverage for the agent catalog over the websocket.

use futures_util::{SinkExt, StreamExt};
use meridian_provider::ProviderRegistry;
use meridian_provider::agents::LaunchAgent;
use meridian_server::Runtime;
use meridian_server::transport::{ServerEnvelope, TransportConfig, WireError, serve};
use meridian_store::{Store, StoredEvent};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as SocketMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type TestSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[tokio::test]
async fn websocket_agent_catalog_hides_secrets_and_only_enables_what_is_installed() {
    let data = tempfile::tempdir().unwrap();
    let runtime = Runtime::with_workspace(
        Store::open_in_memory().await.unwrap(),
        ProviderRegistry::default(),
        data.path().to_path_buf(),
        false,
    )
    .await
    .unwrap();
    runtime
        .protect_launch_agents(vec![LaunchAgent {
            id: "pinned".into(),
            name: "Pinned".into(),
            command: "/bin/sh".into(),
            args: vec![],
        }])
        .await;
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
    let mut backlog = Vec::new();

    let missing = call_result(
        &mut socket,
        &mut backlog,
        "missing",
        "provider.setAgentEnabled",
        json!({"id": "goose", "enabled": true}),
    )
    .await
    .expect_err("a missing agent is refused");
    assert_eq!(missing.code, -32603);
    assert!(missing.message.contains("not installed"));
    assert!(!missing.message.contains("npx"));
    assert!(!missing.message.contains('/'));
    assert!(!data.path().join("providers.json").exists());

    let claude = call_result(
        &mut socket,
        &mut backlog,
        "claude",
        "provider.setAgentEnabled",
        json!({"id": "claude", "enabled": true}),
    )
    .await
    .expect_err("claude is not installed here");
    assert!(claude.message.contains("not installed"));
    assert!(!claude.message.contains("claude-agent-acp"));
    assert!(!claude.message.contains("npx"));

    let pinned = call_result(
        &mut socket,
        &mut backlog,
        "pinned",
        "provider.setAgentEnabled",
        json!({"id": "pinned", "enabled": false}),
    )
    .await
    .expect_err("a launch flag stays pinned");
    assert!(pinned.message.contains("--acp"));
    assert!(!pinned.message.contains("/bin/sh"));

    let rejected = call_result(
        &mut socket,
        &mut backlog,
        "rejected",
        "provider.saveAgent",
        json!({
            "id": "shell-agent",
            "name": "",
            "command": "/bin/sh",
            "env": {"TOKEN": "secret-value"},
            "mcp_servers": [{"token": "mcp-token"}]
        }),
    )
    .await
    .expect_err("an empty name is refused");
    assert!(!rejected.message.contains("secret-value"));
    assert!(!rejected.message.contains("mcp-token"));

    let invalid = call_result(
        &mut socket,
        &mut backlog,
        "invalid",
        "provider.setAgentEnabled",
        json!({}),
    )
    .await
    .expect_err("missing fields are invalid params");
    assert_eq!(invalid.code, -32602);
    assert_eq!(invalid.message, "Invalid agent settings.");

    let secret_env = "secret-value";
    let secret_mcp = "mcp-token";
    let saved = call(
        &mut socket,
        &mut backlog,
        "save",
        "provider.saveAgent",
        json!({
            "id": "shell-agent",
            "name": "Shell",
            "command": "/bin/sh",
            "args": ["-c", "true"],
            "env": {"TOKEN": secret_env},
            "mcp_servers": [{"token": secret_mcp}]
        }),
    )
    .await;
    assert_no_secrets(&saved);
    assert!(saved["agents"].as_array().unwrap().iter().any(|agent| {
        agent["id"] == "shell-agent" && agent["enabled"] == true && agent["ready"] == true
    }));
    assert!(
        saved["agents"]
            .as_array()
            .unwrap()
            .iter()
            .all(|agent| { agent.get("env").is_none() && agent.get("mcp_servers").is_none() })
    );
    let listed = runtime.providers();
    assert!(listed.iter().any(|item| item.instance_id == "shell-agent"));

    let path = data.path().join("providers.json");
    let stored = std::fs::read_to_string(&path).unwrap();
    assert!(stored.contains(secret_env));
    assert!(stored.contains(secret_mcp));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    for (id, method) in [
        ("list", "provider.listAgents"),
        ("reload", "provider.reloadAgents"),
    ] {
        let body = call(&mut socket, &mut backlog, id, method, json!({})).await;
        assert_no_secrets(&body);
    }
    let disabled = call(
        &mut socket,
        &mut backlog,
        "disable",
        "provider.setAgentEnabled",
        json!({"id": "shell-agent", "enabled": false}),
    )
    .await;
    assert_no_secrets(&disabled);
    assert!(
        runtime
            .providers()
            .iter()
            .all(|item| item.instance_id != "shell-agent")
    );
    let enabled = call(
        &mut socket,
        &mut backlog,
        "enable",
        "provider.setAgentEnabled",
        json!({"id": "shell-agent", "enabled": true}),
    )
    .await;
    assert_no_secrets(&enabled);
    assert!(
        runtime
            .providers()
            .iter()
            .any(|item| item.instance_id == "shell-agent")
    );

    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    file["providers"][0]["enabled"] = json!(false);
    std::fs::write(&path, serde_json::to_vec_pretty(&file).unwrap()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let reloaded = call(
        &mut socket,
        &mut backlog,
        "reload-edit",
        "provider.reloadAgents",
        json!({}),
    )
    .await;
    assert_no_secrets(&reloaded);
    assert!(
        reloaded["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|agent| { agent["id"] == "shell-agent" && agent["enabled"] == false })
    );
    assert!(
        runtime
            .providers()
            .iter()
            .all(|item| item.instance_id != "shell-agent")
    );
    assert!(std::fs::read_to_string(&path).unwrap().contains(secret_env));

    let writer = runtime.clone();
    let reader = runtime.clone();
    let ((), ()) = tokio::join!(
        async move {
            for enabled in [true, false, true, false, true, false] {
                writer
                    .set_agent_enabled("shell-agent", enabled)
                    .await
                    .unwrap();
            }
        },
        async move {
            for _ in 0..6 {
                reader.reload_agents().await.unwrap();
            }
        },
    );
    let view = runtime.list_agents().await.unwrap();
    let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let disk_enabled = on_disk["providers"][0]["enabled"].as_bool().unwrap();
    let memory_enabled = view
        .agents
        .iter()
        .find(|agent| agent.id == "shell-agent")
        .unwrap()
        .enabled;
    assert_eq!(memory_enabled, disk_enabled);
    assert_eq!(
        runtime
            .providers()
            .iter()
            .any(|item| item.instance_id == "shell-agent"),
        disk_enabled
    );
    let listed = call(
        &mut socket,
        &mut backlog,
        "after-race",
        "provider.listAgents",
        json!({}),
    )
    .await;
    assert_no_secrets(&listed);
    assert!(std::fs::read_to_string(&path).unwrap().contains(secret_env));
    assert!(std::fs::read_to_string(&path).unwrap().contains(secret_mcp));

    std::fs::write(&path, b"{").unwrap();
    let corrupt = call_result(
        &mut socket,
        &mut backlog,
        "corrupt",
        "provider.reloadAgents",
        json!({}),
    )
    .await
    .expect_err("corrupt settings are refused");
    assert!(!corrupt.message.contains(secret_env));
    assert_eq!(std::fs::read(&path).unwrap(), b"{");
    let still = runtime.list_agents().await.unwrap();
    assert_eq!(
        still
            .agents
            .iter()
            .find(|agent| agent.id == "shell-agent")
            .unwrap()
            .enabled,
        memory_enabled
    );

    socket.close(None).await.unwrap();
    server.shutdown().await.unwrap();
}

fn assert_no_secrets(body: &Value) {
    let text = body.to_string();
    assert!(!text.contains("secret-value"), "{text}");
    assert!(!text.contains("mcp-token"), "{text}");
}

async fn call(
    socket: &mut TestSocket,
    backlog: &mut Vec<StoredEvent>,
    id: &str,
    method: &str,
    params: Value,
) -> Value {
    call_result(socket, backlog, id, method, params)
        .await
        .unwrap_or_else(|error| panic!("{method} failed: {error:?}"))
}

async fn call_result(
    socket: &mut TestSocket,
    backlog: &mut Vec<StoredEvent>,
    id: &str,
    method: &str,
    params: Value,
) -> Result<Value, WireError> {
    socket
        .send(SocketMessage::Text(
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
                return match error {
                    Some(error) => Err(error),
                    None => Ok(result.expect("successful response missing result")),
                };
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

async fn read_envelope(socket: &mut TestSocket) -> ServerEnvelope {
    loop {
        let message = socket
            .next()
            .await
            .expect("socket closed")
            .expect("socket error");
        if let SocketMessage::Text(text) = message {
            return serde_json::from_str(&text).expect("invalid server envelope");
        }
    }
}
