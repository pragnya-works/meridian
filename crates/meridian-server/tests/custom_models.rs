#![cfg(unix)]

use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use meridian_core::domain::{
    InteractionMode, MessageRole, ModelSelection, PermissionDecision, RunStatus, RuntimeMode,
};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::ProviderRegistry;
use meridian_server::custom_models::{CustomModelInput, CustomReasoning, ModelProtocol};
use meridian_server::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime, UpdateThreadInput,
};
use meridian_store::Store;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

const MODEL: &str = "vendor/upstream-model";
const FILE_CONTENTS: &str = "Unique contents of the workspace file";
const WRITTEN: &str = "Text written after approval";
const REPLY: &str = "The workspace files were read and written.";

struct Endpoint {
    protocol: ModelProtocol,
    key: String,
    file: String,
    output: String,
    calls: AtomicUsize,
}

async fn endpoint(
    State(state): State<Arc<Endpoint>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let (path, auth_name, auth_value) = match state.protocol {
        ModelProtocol::OpenAi => (
            "/gateway/v1/chat/completions",
            "authorization",
            format!("Bearer {}", state.key),
        ),
        ModelProtocol::Anthropic => ("/gateway/v1/messages", "x-api-key", state.key.clone()),
    };
    assert_eq!(uri.path(), path);
    assert_eq!(body["model"], MODEL);
    assert_eq!(body["stream"], true);
    assert!(!body.to_string().contains(&state.key));
    assert!(
        headers.get(auth_name).and_then(|value| value.to_str().ok()) == Some(&auth_value),
        "incorrect upstream authentication"
    );
    if state.protocol == ModelProtocol::Anthropic {
        assert_eq!(headers["anthropic-version"], "2023-06-01");
    }
    let Some(tools) = body["tools"].as_array() else {
        // OpenCode can use the same model to title the session in parallel.
        return text_response(state.protocol, "Workspace file");
    };
    let available = |name: &str| {
        tools.iter().any(|tool| {
            tool["name"]
                .as_str()
                .or_else(|| tool["function"]["name"].as_str())
                == Some(name)
        })
    };
    let step = state.calls.fetch_add(1, Ordering::SeqCst);
    match (state.protocol, step) {
        (ModelProtocol::OpenAi, 0..=2) => assert_eq!(body["reasoning_effort"], "vendor_deep"),
        (ModelProtocol::Anthropic, 0..=2) => {
            assert_eq!(body["thinking"], json!({"type": "adaptive"}));
            assert_eq!(body["output_config"]["effort"], "high");
        }
        (ModelProtocol::Anthropic, 4) => {
            assert_eq!(
                body["thinking"],
                json!({"type": "enabled", "budget_tokens": 2048})
            );
            assert!(
                !body["output_config"]
                    .as_object()
                    .is_some_and(|config| config.contains_key("effort"))
            );
        }
        (_, 3) => {
            assert!(body.get("reasoning_effort").is_none());
            assert!(body.get("thinking").is_none());
            assert!(
                !body["output_config"]
                    .as_object()
                    .is_some_and(|config| config.contains_key("effort"))
            );
        }
        _ => {}
    }
    match step {
        0 => {
            assert!(
                body["messages"]
                    .to_string()
                    .contains("Read the workspace file.")
            );
            assert!(available("read"));
            tool_response(
                state.protocol,
                "call_read",
                "read",
                json!({"path": state.file}),
            )
        }
        1 => {
            assert!(
                body["messages"].to_string().contains(FILE_CONTENTS),
                "missing tool result: {:?}",
                body["messages"].as_array().and_then(|items| items.last())
            );
            assert!(available("write"));
            tool_response(
                state.protocol,
                "call_write",
                "write",
                json!({"path": state.output, "content": WRITTEN}),
            )
        }
        2 => {
            assert_eq!(std::fs::read_to_string(&state.output).unwrap(), WRITTEN);
            text_response(state.protocol, REPLY)
        }
        3 | 4 => text_response(state.protocol, "Acknowledged."),
        _ => (StatusCode::BAD_REQUEST, "Unexpected number of model calls").into_response(),
    }
}

fn tool_response(protocol: ModelProtocol, id: &str, name: &str, args: Value) -> Response {
    match protocol {
        ModelProtocol::OpenAi => openai([
            (
                json!({"role":"assistant","tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}]}),
                Value::Null,
            ),
            (json!({}), json!("tool_calls")),
        ]),
        ModelProtocol::Anthropic => anthropic(
            json!({"type":"tool_use","id":id,"name":name,"input":{}}),
            json!({"type":"input_json_delta","partial_json":args.to_string()}),
            "tool_use",
        ),
    }
}

fn text_response(protocol: ModelProtocol, text: &str) -> Response {
    match protocol {
        ModelProtocol::OpenAi => openai([
            (json!({"role":"assistant","content":text}), Value::Null),
            (json!({}), json!("stop")),
        ]),
        ModelProtocol::Anthropic => anthropic(
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":text}),
            "end_turn",
        ),
    }
}

fn openai(chunks: [(Value, Value); 2]) -> Response {
    let mut data = String::new();
    for (delta, finish) in chunks {
        data += &format!(
            "data: {}\n\n",
            json!({
                "id": "chatcmpl-meridian",
                "object": "chat.completion.chunk",
                "created": 1700000000,
                "model": MODEL,
                "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]
            })
        );
    }
    data += "data: [DONE]\n\n";
    ([(header::CONTENT_TYPE, "text/event-stream")], data).into_response()
}

fn anthropic(block: Value, delta: Value, stop: &str) -> Response {
    let frames = [
        json!({"type":"message_start","message":{"id":"msg_meridian","type":"message","role":"assistant","content":[],"model":MODEL,"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":32,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":block}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":stop,"stop_sequence":null},"usage":{"output_tokens":15}}),
        json!({"type":"message_stop"}),
    ];
    let data = frames
        .iter()
        .map(|frame| {
            format!(
                "event: {}\ndata: {frame}\n\n",
                frame["type"].as_str().unwrap()
            )
        })
        .collect::<String>();
    ([(header::CONTENT_TYPE, "text/event-stream")], data).into_response()
}

// The real coding-agent executable is deliberately not downloaded by tests.
// Run with OpenCode 2.x installed on the host.
#[tokio::test]
#[ignore = "requires OpenCode 2.x; use cargo test -p meridian-server --test custom_models -- --ignored"]
async fn openai_compatible_runs_workspace_tool_through_opencode() {
    exercise(ModelProtocol::OpenAi).await;
}

#[tokio::test]
#[ignore = "requires OpenCode 2.x; use cargo test -p meridian-server --test custom_models -- --ignored"]
async fn anthropic_compatible_runs_workspace_tool_through_opencode() {
    exercise(ModelProtocol::Anthropic).await;
}

async fn exercise(protocol: ModelProtocol) {
    tokio::time::timeout(Duration::from_secs(55), async {
        let data = tempfile::tempdir().unwrap();
        let workspace = data.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let file = workspace.join("example.txt");
        let output = workspace.join("written.txt");
        std::fs::write(&file, FILE_CONTENTS).unwrap();
        let endpoint_state = Arc::new(Endpoint {
            protocol,
            key: Uuid::new_v4().to_string(),
            file: file.to_string_lossy().into_owned(),
            output: output.to_string_lossy().into_owned(),
            calls: AtomicUsize::new(0),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let upstream = tokio::spawn(
            axum::serve(
                listener,
                Router::new()
                    .route("/{*operation}", post(endpoint))
                    .with_state(endpoint_state.clone()),
            )
            .into_future(),
        );
        let store = Store::open_in_memory().await.unwrap();
        let (effort, budgets) = match protocol {
            ModelProtocol::OpenAi => ("vendor_deep", vec![]),
            ModelProtocol::Anthropic => ("high", vec![2048]),
        };
        let custom = CustomModelInput {
            id: "private-coder".into(),
            name: "Private Coder".into(),
            model: MODEL.into(),
            api_key: endpoint_state.key.clone(),
            anthropic_bearer: false,
            protocol,
            context_tokens: 32768,
            output_tokens: 4096,
            endpoint: format!("http://{address}/gateway/v1"),
            reasoning: CustomReasoning {
                effort: vec![effort.into()],
                budgets,
            },
        };
        let runtime = Runtime::with_workspace(
            store.clone(),
            ProviderRegistry::default(),
            data.path().into(),
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            runtime.add_custom_model(custom.clone()).await.unwrap(),
            custom.id
        );
        assert!(runtime.add_custom_model(custom.clone()).await.is_err());
        drop(runtime);

        let runtime = Runtime::with_workspace(
            store,
            ProviderRegistry::default(),
            data.path().into(),
            false,
        )
        .await
        .unwrap();
        let provider = runtime
            .providers()
            .into_iter()
            .find(|provider| provider.instance_id == custom.id)
            .unwrap();
        assert!(provider.capabilities.approvals);
        let models = runtime
            .provider_models(&custom.id, workspace.to_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].name, custom.name);
        let mut expected_choices = vec![effort, "default"];
        if protocol == ModelProtocol::Anthropic {
            expected_choices.push("budget-2048");
        }
        let mut choices: Vec<_> = models[0]
            .reasoning_efforts
            .iter()
            .map(|effort| effort.id.as_str())
            .collect();
        choices.sort_unstable();
        expected_choices.sort_unstable();
        assert_eq!(choices, expected_choices);
        assert_eq!(
            models[0].default_reasoning_effort.as_deref(),
            Some("default")
        );
        assert_eq!(endpoint_state.calls.load(Ordering::SeqCst), 0);
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Endpoint test".into(),
                workspace_root: workspace.to_string_lossy().into_owned(),
            })
            .await
            .unwrap();
        let thread_id = ThreadId::new();
        let mut events = runtime.subscribe_events();
        let mut selection = ModelSelection {
            provider_instance_id: custom.id,
            model: Some(models[0].id.clone()),
            options: [("effort".into(), json!(effort))].into(),
        };
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Custom endpoint turn".into(),
                model_selection: selection.clone(),
                runtime_mode: RuntimeMode::ApprovalRequired,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: Some(MessageInput {
                    message_id: MessageId::new(),
                    text: "Read the workspace file.".into(),
                    attachments: vec![],
                    output_schema: None,
                }),
            })
            .await
            .unwrap();
        let mut approved = false;
        'terminal: loop {
            let batch = events.recv().await.unwrap();
            for event in batch {
                if let DomainEventKind::RuntimeRequestUpdated { request } = &event.event.kind
                    && request.thread_id == thread_id
                    && request.resolved_at.is_none()
                {
                    assert!(!output.exists(), "write happened before approval");
                    runtime
                        .resolve_permission(
                            thread_id.clone(),
                            request.id.clone(),
                            PermissionDecision::Accept,
                        )
                        .await
                        .unwrap();
                    approved = true;
                }
                if let DomainEventKind::RunUpdated { run } = event.event.kind
                    && run.thread_id == thread_id
                    && !run.status.is_active()
                {
                    assert_eq!(
                        run.status,
                        RunStatus::Completed,
                        "{:?}; upstream calls: {}",
                        run.error,
                        endpoint_state.calls.load(Ordering::SeqCst)
                    );
                    break 'terminal;
                }
            }
        }
        let state = runtime.load_thread(thread_id.clone()).await.unwrap();
        assert!(
            state
                .messages
                .iter()
                .any(|message| message.role == MessageRole::Assistant
                    && message.text.contains(REPLY))
        );
        assert!(approved, "the edit never requested approval");
        assert_eq!(endpoint_state.calls.load(Ordering::SeqCst), 3);
        for next in std::iter::once(None)
            .chain((protocol == ModelProtocol::Anthropic).then_some(Some("budget-2048")))
        {
            selection.options.clear();
            if let Some(next) = next {
                selection.options.insert("effort".into(), json!(next));
            }
            runtime
                .update_thread(UpdateThreadInput {
                    thread_id: thread_id.clone(),
                    model_selection: Some(selection.clone()),
                    title: None,
                    interaction_mode: None,
                    runtime_mode: None,
                    worktree_isolation: None,
                })
                .await
                .unwrap();
            let mut events = runtime.subscribe_events();
            runtime
                .dispatch_message(DispatchMessageInput {
                    thread_id: thread_id.clone(),
                    message_id: MessageId::new(),
                    text: "Please acknowledge.".into(),
                })
                .await
                .unwrap();
            'followup: loop {
                for event in events.recv().await.unwrap() {
                    if let DomainEventKind::RunUpdated { run } = event.event.kind
                        && run.thread_id == thread_id
                        && !run.status.is_active()
                    {
                        assert_eq!(run.status, RunStatus::Completed, "{:?}", run.error);
                        break 'followup;
                    }
                }
            }
        }
        assert_eq!(
            endpoint_state.calls.load(Ordering::SeqCst),
            if protocol == ModelProtocol::Anthropic {
                5
            } else {
                4
            }
        );
        upstream.abort();
    })
    .await
    .expect("real custom coding-agent turn did not settle");
}
