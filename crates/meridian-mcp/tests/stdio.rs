use meridian_core::domain::{Message, RunStatus, RuntimeMode};
use meridian_core::ids::{MessageId, RunId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, TerminalRunStatus};
use meridian_mcp::McpServer;
use meridian_provider::{
    ProviderAttachment, ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError,
    ProviderEvent, ProviderRegistry, ProviderTurnRequest, ReplayProvider, SteerDelivery,
};
use meridian_server::Runtime;
use meridian_store::Store;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};
use tokio::sync::mpsc;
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
    let server = McpServer::new(runtime, RuntimeMode::ApprovalRequired);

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
    let server = McpServer::new(runtime, RuntimeMode::ApprovalRequired);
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

/// Keeps each turn open until it has been steered twice, then replies with
/// every steer it received.
#[derive(Default)]
struct SteerableProvider {
    active: tokio::sync::Mutex<Option<(RunId, mpsc::UnboundedSender<String>)>>,
}

#[async_trait::async_trait]
impl ProviderDriver for SteerableProvider {
    fn instance_id(&self) -> &str {
        "steerable"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "steerable".into(),
            display_name: "Steerable".into(),
            driver: "test".into(),
            capabilities: ProviderCapabilities {
                steer: true,
                ..Default::default()
            },
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let (steers, mut received) = mpsc::unbounded_channel();
        *self.active.lock().await = Some((request.run.id.clone(), steers));
        let (thread_id, run_id) = (request.thread.id.clone(), request.run.id.clone());
        let send = |event| async {
            events
                .send(event)
                .await
                .map_err(|_| ProviderError::EventConsumerStopped)
        };
        send(ProviderEvent::TurnStarted {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        })
        .await?;
        let mut text = format!("working on {}", request.prompt.text);
        for _ in 0..2 {
            let steer = received.recv().await.expect("the test steers twice");
            text.push_str(&format!(" | steered with {steer}"));
        }
        send(ProviderEvent::AssistantDelta {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            message_id: MessageId::new(),
            text,
            stream_timing: None,
        })
        .await?;
        send(ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        })
        .await
    }

    async fn steer_turn(
        &self,
        _thread_id: &ThreadId,
        run_id: &RunId,
        message: &Message,
        _attachments: &[ProviderAttachment],
    ) -> Result<SteerDelivery, ProviderError> {
        Ok(match self.active.lock().await.as_ref() {
            Some((active, steers))
                if active == run_id && steers.send(message.text.clone()).is_ok() =>
            {
                SteerDelivery::Accepted
            }
            _ => SteerDelivery::Unavailable,
        })
    }
}

async fn wait_for_run(
    events: &mut tokio::sync::broadcast::Receiver<Vec<meridian_store::StoredEvent>>,
    run_id: &str,
    status: RunStatus,
) {
    timeout(Duration::from_secs(10), async {
        loop {
            let batch = events.recv().await.expect("event stream closed");
            if batch.iter().any(|stored| {
                matches!(&stored.event.kind, DomainEventKind::RunUpdated { run }
                    if run.id.as_str() == run_id && run.status == status)
            }) {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("run {run_id} never reached {status:?}"));
}

fn run_for_message<'a>(state: &'a Value, message_id: &Value) -> &'a Value {
    state["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["trigger_message_id"] == *message_id)
        .unwrap()
}

#[tokio::test]
async fn stdio_mcp_server_steers_the_running_turn_with_new_and_queued_messages() {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(SteerableProvider::default()));
    let runtime = Runtime::new(store, providers).await.unwrap();
    let mut events = runtime.subscribe_events();
    let server = McpServer::new(runtime, RuntimeMode::ApprovalRequired);
    let (client_writer, server_reader) = duplex(128 * 1024);
    let (server_writer, client_reader) = duplex(128 * 1024);
    let server_task = tokio::spawn(async move { server.serve(server_reader, server_writer).await });
    let mut writer = client_writer;
    let mut client_reader = client_reader;
    let mut reader = BufReader::new(&mut client_reader).lines();
    let mut next_id = 0;
    let mut tool = async |name: &str, arguments: Value| {
        next_id += 1;
        let result = call(
            &mut writer,
            &mut reader,
            next_id,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
        .await;
        assert_ne!(result["isError"], true, "{name} failed: {result}");
        result["structuredContent"].clone()
    };

    let project = tool(
        "meridian_project_create",
        json!({"title":"Steer project","workspaceRoot":"/tmp/meridian-mcp-steer"}),
    )
    .await;
    let thread = tool(
        "meridian_thread_create",
        json!({"projectId":project["projectId"],"title":"Steer thread","providerInstanceId":"steerable"}),
    )
    .await;
    let thread_id = thread["threadId"].clone();
    let first = tool(
        "meridian_message_send",
        json!({"threadId":thread_id,"text":"the report"}),
    )
    .await;
    let state = tool("meridian_thread_read", json!({"threadId":thread_id})).await;
    let first_run = run_for_message(&state, &first["messageId"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_run(&mut events, &first_run, RunStatus::Running).await;

    let queued = tool(
        "meridian_message_send",
        json!({"threadId":thread_id,"text":"use the queued note"}),
    )
    .await;
    let state = tool("meridian_thread_read", json!({"threadId":thread_id})).await;
    let queued_run = run_for_message(&state, &queued["messageId"]);
    assert_eq!(queued_run["status"], "queued");
    tool(
        "meridian_queue_steer",
        json!({"threadId":thread_id,"runId":queued_run["id"],"targetRunId":first_run}),
    )
    .await;
    let steered = tool(
        "meridian_message_steer",
        json!({"threadId":thread_id,"runId":first_run,"text":"go left"}),
    )
    .await;
    wait_for_run(&mut events, &first_run, RunStatus::Completed).await;

    let state = tool("meridian_thread_read", json!({"threadId":thread_id})).await;
    let reply = state["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "assistant")
        .unwrap();
    assert_eq!(
        reply["text"],
        "working on the report | steered with use the queued note | steered with go left"
    );
    for message_id in [&queued["messageId"], &steered["messageId"]] {
        let message = state["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["id"] == *message_id)
            .unwrap();
        assert_eq!(
            message["run_id"], first_run,
            "steers belong to the steered turn"
        );
        assert_eq!(run_for_message(&state, message_id)["status"], "completed");
    }

    drop(writer);
    server_task.await.unwrap().unwrap();
}
