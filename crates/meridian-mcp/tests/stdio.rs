use meridian_mcp::McpServer;
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::Runtime;
use meridian_store::Store;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};
use tokio::time::{Duration, timeout};

async fn write_message(writer: &mut tokio::io::DuplexStream, value: Value) {
    let mut bytes = serde_json::to_vec(&value).unwrap();
    bytes.push(b'\n');
    writer.write_all(&bytes).await.unwrap();
    writer.flush().await.unwrap();
}

async fn read_message(
    reader: &mut tokio::io::Lines<BufReader<&mut tokio::io::DuplexStream>>,
) -> Value {
    let line = timeout(Duration::from_secs(10), reader.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(&line).unwrap()
}

async fn call(
    writer: &mut tokio::io::DuplexStream,
    reader: &mut tokio::io::Lines<BufReader<&mut tokio::io::DuplexStream>>,
    id: u64,
    method: &str,
    params: Value,
) -> Value {
    write_message(
        writer,
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
    )
    .await;
    let response = read_message(reader).await;
    assert_eq!(response["id"], id);
    assert!(response.get("error").is_none(), "RPC failed: {response}");
    response["result"].clone()
}

#[tokio::test]
async fn stdio_mcp_server_creates_threads_and_waits_for_replay_completion() {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ReplayProvider::default()));
    let runtime = Runtime::new(store, providers).await.unwrap();
    let server = McpServer::new(runtime);

    let (client_writer, server_reader) = duplex(128 * 1024);
    let (server_writer, client_reader) = duplex(128 * 1024);
    let server_task = tokio::spawn(async move { server.serve(server_reader, server_writer).await });
    let mut writer = client_writer;
    let mut client_reader = client_reader;
    let mut reader = BufReader::new(&mut client_reader).lines();

    let initialize = call(
        &mut writer,
        &mut reader,
        1,
        "initialize",
        json!({
            "protocolVersion":"2025-06-18",
            "capabilities":{},
            "clientInfo":{"name":"mcp-e2e","version":"1"}
        }),
    )
    .await;
    assert_eq!(initialize["protocolVersion"], "2025-06-18");

    let tools = call(&mut writer, &mut reader, 2, "tools/list", json!({})).await;
    assert!(
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "meridian_message_send")
    );
    assert!(
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "meridian_queue_edit"
                && tool["inputSchema"]["required"] == json!(["threadId", "runId", "text"]))
    );

    let project = call(
        &mut writer,
        &mut reader,
        3,
        "tools/call",
        json!({
            "name":"meridian_project_create",
            "arguments":{"title":"MCP project","workspaceRoot":"/tmp/meridian-mcp-test"}
        }),
    )
    .await;
    let project_id = project["structuredContent"]["projectId"]
        .as_str()
        .unwrap()
        .to_owned();

    let thread = call(&mut writer, &mut reader, 4, "tools/call", json!({
        "name":"meridian_thread_create",
        "arguments":{"projectId":project_id,"title":"MCP thread","providerInstanceId":"replay","model":"replay-small"}
    })).await;
    let thread_id = thread["structuredContent"]["threadId"]
        .as_str()
        .unwrap()
        .to_owned();

    let sent = call(&mut writer, &mut reader, 5, "tools/call", json!({
        "name":"meridian_message_send",
        "arguments":{"threadId":thread_id,"text":"hello through MCP","wait":true,"timeoutMs":10000}
    })).await;
    assert_eq!(sent["structuredContent"]["completed"], true);
    let state = &sent["structuredContent"]["thread"];
    let assistant_text = state["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "assistant")
        .map(|message| message["text"].as_str().unwrap_or_default())
        .collect::<String>();
    assert_eq!(assistant_text, "Replay response to: hello through MCP");
    assert!(state["runs"].as_array().unwrap().iter().all(|run| matches!(
        run["status"].as_str(),
        Some("completed" | "failed" | "cancelled" | "interrupted")
    )));

    drop(writer);
    server_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn stdio_mcp_server_reports_tool_errors_without_crashing() {
    let store = Store::open_in_memory().await.unwrap();
    let runtime = Runtime::new(store, ProviderRegistry::default())
        .await
        .unwrap();
    let server = McpServer::new(runtime);
    let (client_writer, server_reader) = duplex(64 * 1024);
    let (server_writer, client_reader) = duplex(64 * 1024);
    tokio::spawn(async move { server.serve(server_reader, server_writer).await });
    let mut writer = client_writer;
    let mut client_reader = client_reader;
    let mut reader = BufReader::new(&mut client_reader).lines();

    let result = call(
        &mut writer,
        &mut reader,
        1,
        "tools/call",
        json!({
            "name":"missing_tool",
            "arguments":{}
        }),
    )
    .await;
    assert_eq!(result["isError"], true);
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown tool")
    );
}
