use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode, ThreadState};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_mcp::McpServer;
use meridian_provider::{
    ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent,
    ProviderRegistry, ProviderTurnRequest,
};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime};
use meridian_store::Store;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};
use tokio::sync::mpsc;
use tokio::time::timeout;

struct Echo;

#[async_trait::async_trait]
impl ProviderDriver for Echo {
    fn instance_id(&self) -> &str {
        "echo"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "echo".into(),
            display_name: "Echo".into(),
            driver: "test".into(),
            capabilities: ProviderCapabilities::default(),
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        events
            .send(ProviderEvent::TurnFinished {
                thread_id: request.thread.id,
                run_id: request.run.id,
                status: TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }
}

async fn finished(runtime: &Runtime, thread_id: &ThreadId, turns: usize) -> ThreadState {
    let mut events = runtime.subscribe_events();
    timeout(Duration::from_secs(60), async {
        loop {
            let state = runtime.load_thread(thread_id.clone()).await.unwrap();
            if state.runs.len() == turns && state.active_run().is_none() {
                return state;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}

async fn read_as_an_agent(runtime: Runtime, thread_id: &ThreadId) -> String {
    let server = McpServer::new(runtime, RuntimeMode::FullAccess);
    let (mut writer, input) = duplex(64 * 1024);
    let (output, reader) = duplex(1024 * 1024);
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "meridian_thread_read", "arguments": {"threadId": thread_id}
    }});
    writer
        .write_all(format!("{call}\n").as_bytes())
        .await
        .unwrap();
    drop(writer);
    let mut lines = BufReader::new(reader).lines();
    let (served, answer) = tokio::join!(server.serve(BufReader::new(input), output), async {
        timeout(Duration::from_secs(60), lines.next_line()).await
    });
    served.unwrap();
    let answer: Value = serde_json::from_str(&answer.unwrap().unwrap().unwrap()).unwrap();
    answer["result"]["structuredContent"].to_string()
}

#[tokio::test]
async fn an_agent_reading_a_rewound_thread_does_not_see_what_was_removed() {
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(Echo));
    let store = Store::open_in_memory().await.unwrap();
    let runtime = Runtime::new(store, providers).await.unwrap();
    let project_id = ProjectId::new();
    let folder = tempfile::tempdir().unwrap();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Project".into(),
            workspace_root: folder.path().display().to_string(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Words".into(),
            model_selection: ModelSelection {
                provider_instance_id: "echo".into(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: None,
        })
        .await
        .unwrap();
    for (turns, text) in [(1, "kept words"), (2, "removed words")] {
        runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: thread_id.clone(),
                message_id: MessageId::new(),
                text: text.into(),
            })
            .await
            .unwrap();
        finished(&runtime, &thread_id, turns).await;
    }
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    runtime
        .rewind_thread(thread_id.clone(), state.runs[1].id.clone(), None)
        .await
        .unwrap();
    let read = read_as_an_agent(runtime, &thread_id).await;
    assert!(read.contains("kept words"), "{read}");
    assert!(!read.contains("removed words"), "{read}");
}
