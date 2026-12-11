#![cfg(unix)]

use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use futures_util::{SinkExt, StreamExt};
use meridian_core::domain::{
    InteractionMode, MessageRole, ModelSelection, PermissionDecision, ProviderRequestKind,
    RunStatus, RuntimeMode,
};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_core::user_input::{Answer, AnswerText, InputStatus, TextAnswer};
use meridian_provider::ProviderRegistry;
use meridian_server::custom_models::{
    ApiKey, CustomModelEdit, CustomModelInput, CustomModelSettings, CustomReasoning, ModelProtocol,
    SavedCustomModel,
};
use meridian_server::transport::{ServerEnvelope, TransportConfig, serve};
use meridian_server::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime, UpdateThreadInput,
};
use meridian_store::Store;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_tungstenite::{connect_async, tungstenite::Message};
use uuid::Uuid;

const MODEL: &str = "vendor/upstream-model";
const EDITED_MODEL: &str = "vendor/renamed-model";
const EDITED_NAME: &str = "Edited Coder";
const FILE_CONTENTS: &str = "Unique contents of the workspace file";
const WRITTEN: &str = "Text written after approval";
const REPLY: &str = "The workspace files were read and written.";

struct Endpoint {
    protocol: ModelProtocol,
    key: String,
    /// The key, base path, and model ID the model is edited to mid-turn.
    edited_key: String,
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
    let operation = match state.protocol {
        ModelProtocol::OpenAi => "chat/completions",
        ModelProtocol::Anthropic => "messages",
    };
    let edited = match uri.path().strip_suffix(operation) {
        Some("/gateway/v1/") => false,
        Some("/edited/v1/") => true,
        _ => panic!("unexpected upstream path {}", uri.path()),
    };
    let (model, key) = if edited {
        (EDITED_MODEL, &state.edited_key)
    } else {
        (MODEL, &state.key)
    };
    let (auth_name, auth_value) = match state.protocol {
        ModelProtocol::OpenAi => ("authorization", format!("Bearer {key}")),
        ModelProtocol::Anthropic => ("x-api-key", key.clone()),
    };
    assert_eq!(body["model"], model);
    assert_eq!(body["stream"], true);
    assert!(!body.to_string().contains(&state.key));
    assert!(!body.to_string().contains(&state.edited_key));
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
    // The turn running during the edit finishes on the settings it started
    // with; every later turn uses the edited endpoint, model ID, and key.
    assert_eq!(
        edited,
        step >= 3,
        "model call {step} used the wrong settings"
    );
    match (state.protocol, step) {
        (ModelProtocol::OpenAi, 0..=2) => assert_eq!(body["reasoning_effort"], "vendor_deep"),
        (ModelProtocol::Anthropic, 0..=2) => {
            assert_eq!(body["thinking"], json!({"type": "adaptive"}));
            assert_eq!(body["output_config"]["effort"], "high");
        }
        (ModelProtocol::OpenAi, 4) => assert_eq!(body["reasoning_effort"], "vendor_fast"),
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
        (_, 3 | 5) => {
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
        3..=5 => {
            assert!(
                body["messages"].to_string().contains(REPLY),
                "the edited model lost the agent's conversation history"
            );
            text_response(state.protocol, "Acknowledged.")
        }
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

#[tokio::test]
#[ignore = "requires OpenCode 2.x; use cargo test -p meridian-server --test custom_models -- --ignored"]
async fn custom_model_answers_opencode_questions() {
    const DATABASE: &str = "Which database?";
    const FEATURES: &str = "Which features?";
    const CUSTOM_DATABASE: &str = "DuckDB";
    const CUSTOM_FEATURE: &str = "Point-in-time recovery";
    const DONE: &str = "The model received both answers.";
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream = tokio::spawn(
        axum::serve(
            listener,
            Router::new().route(
                "/v1/chat/completions",
                post(|Json(body): Json<Value>| async move {
                    let Some(tools) = body["tools"].as_array() else {
                        return text_response(ModelProtocol::OpenAi, "Database choices");
                    };
                    assert!(tools.iter().any(|tool| tool["function"]["name"] == "question"));
                    if let Some(result) = body["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|message| message["role"] == "tool")
                    {
                        let result = result.to_string();
                        assert!(result.contains(CUSTOM_DATABASE));
                        assert!(result.contains("Backups"));
                        assert!(result.contains(CUSTOM_FEATURE));
                        assert!(!result.contains("SQLite"));
                        return text_response(ModelProtocol::OpenAi, DONE);
                    }
                    tool_response(
                        ModelProtocol::OpenAi,
                        "call_question",
                        "question",
                        json!({"questions": [
                            {"header": "Database", "question": DATABASE, "options": [
                                {"label": "SQLite", "description": "Embedded"},
                                {"label": "Postgres", "description": "Server"}
                            ]},
                            {"header": "Features", "question": FEATURES, "multiple": true, "options": [
                                {"label": "Backups", "description": "Daily snapshots"},
                                {"label": "Metrics", "description": "Monitoring"}
                            ]}
                        ]}),
                    )
                }),
            ),
        )
        .into_future(),
    );
    tokio::time::timeout(Duration::from_secs(30), async {
        let data = tempfile::tempdir().unwrap();
        let workspace = data.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let runtime = Runtime::with_workspace(
            Store::open_in_memory().await.unwrap(),
            ProviderRegistry::default(),
            data.path().into(),
            false,
        )
        .await
        .unwrap();
        let provider = runtime
            .add_custom_model(CustomModelInput {
                id: "question-model".into(),
                settings: CustomModelSettings {
                    name: "Question model".into(),
                    model: MODEL.into(),
                    anthropic_bearer: false,
                    protocol: ModelProtocol::OpenAi,
                    context_tokens: 32768,
                    output_tokens: 4096,
                    endpoint: format!("http://{address}/v1"),
                    reasoning: CustomReasoning::default(),
                },
                api_key: Uuid::new_v4().to_string(),
            })
            .await
            .unwrap();
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Local question test".into(),
                workspace_root: workspace.to_string_lossy().into_owned(),
            })
            .await
            .unwrap();
        let thread_id = ThreadId::new();
        let mut events = runtime.subscribe_events();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Custom model questions".into(),
                model_selection: ModelSelection {
                    provider_instance_id: provider,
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
                    text: "Before doing any work, ask which database to use and wait for my reply.".into(),
                    attachments: vec![],
                    output_schema: None,
                }),
            })
            .await
            .unwrap();
        let mut answered = false;
        let mut tool_output = None;
        'turn: loop {
            for event in events.recv().await.unwrap() {
                match event.event.kind {
                    DomainEventKind::TurnItemUpdated { item } if item.title.as_deref() == Some("question") => {
                        tool_output = item.text.or(tool_output);
                    }
                    DomainEventKind::RuntimeRequestUpdated { request }
                        if request.resolved_at.is_none() =>
                    {
                        assert!(!answered);
                        assert_eq!(request.kind, ProviderRequestKind::UserInput);
                        let form = request.question_form().unwrap();
                        let [database, features] = form.questions.as_slice() else {
                            panic!("expected two questions, got {:?}", form.questions);
                        };
                        assert_eq!(database.prompt, DATABASE);
                        assert_eq!(features.prompt, FEATURES);
                        assert_eq!(database.text, TextAnswer::Instead);
                        assert_eq!(features.text, TextAnswer::Alongside);
                        assert!(features.multiple);
                        runtime
                            .resolve_user_input(
                                thread_id.clone(),
                                request.id,
                                Some([
                                    (database.id.clone(), Answer {
                                        choices: vec![],
                                        text: Some(AnswerText(CUSTOM_DATABASE.into())),
                                    }),
                                    (features.id.clone(), Answer {
                                        choices: vec![0],
                                        text: Some(AnswerText(CUSTOM_FEATURE.into())),
                                    }),
                                ].into()),
                            )
                            .await
                            .unwrap();
                        answered = true;
                    }
                    DomainEventKind::RunUpdated { run } if !run.status.is_active() => {
                        assert!(
                            answered,
                            "OpenCode ended with {:?} before showing a question: {:?}; tool output: {tool_output:?}",
                            run.status, run.error
                        );
                        assert_eq!(run.status, RunStatus::Completed, "{:?}", run.error);
                        break 'turn;
                    }
                    _ => {}
                }
            }
        }
        let state = runtime.load_thread(thread_id).await.unwrap();
        assert_eq!(state.runtime_requests.len(), 1);
        assert_eq!(state.runtime_requests[0].input_status, Some(InputStatus::Sent));
        assert!(state.messages.iter().any(|message| message.text.contains(DONE)));
        let events = serde_json::to_string(&runtime.events_after(0, 500).await.unwrap()).unwrap();
        assert!(!events.contains(CUSTOM_DATABASE));
        assert!(!events.contains(CUSTOM_FEATURE));
        assert!(
            !state.turn_items.iter().any(|item| item.title.as_deref() == Some("question")),
            "the question card should replace the linked tool card"
        );
    })
    .await
    .expect("real custom-model question did not settle");
    upstream.abort();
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
            edited_key: Uuid::new_v4().to_string(),
            file: file.to_string_lossy().into_owned(),
            output: output.to_string_lossy().into_owned(),
            calls: AtomicUsize::new(0),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let upstream_address = listener.local_addr().unwrap();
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
            settings: CustomModelSettings {
                name: "Private Coder".into(),
                model: MODEL.into(),
                anthropic_bearer: false,
                protocol,
                context_tokens: 32768,
                output_tokens: 4096,
                endpoint: format!("http://{upstream_address}/gateway/v1"),
                reasoning: CustomReasoning {
                    effort: vec![effort.into()],
                    budgets,
                },
            },
            api_key: endpoint_state.key.clone(),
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
        assert_eq!(models[0].name, custom.settings.name);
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
            provider_instance_id: custom.id.clone(),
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
        let token = Uuid::new_v4().to_string();
        let transport = serve(
            runtime.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some(token.clone()),
            },
        )
        .await
        .unwrap();
        let address = transport.local_addr();
        let ticket: Value = reqwest::Client::new()
            .post(format!("http://{address}/auth/tickets"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let (mut socket, _) = connect_async(format!(
            "ws://{address}/ws?ticket={}",
            ticket["ticket"].as_str().unwrap()
        ))
        .await
        .unwrap();
        macro_rules! call {
            ($method:literal, $params:expr) => {{
                socket.send(Message::Text(json!({
                    "id": "settings", "method": $method, "params": $params
                }).to_string().into())).await.unwrap();
                loop {
                    let message = socket.next().await.unwrap().unwrap();
                    if let Message::Text(text) = message
                        && let ServerEnvelope::Response { result, error, .. } =
                            serde_json::from_str(&text).unwrap()
                    {
                        break (result, error);
                    }
                }
            }};
        }
        let new_reasoning = match protocol {
            ModelProtocol::OpenAi => json!({"effort": ["vendor_fast"]}),
            ModelProtocol::Anthropic => json!({"budgets": [2048]}),
        };
        let next_effort = match protocol {
            ModelProtocol::OpenAi => "vendor_fast",
            ModelProtocol::Anthropic => "budget-2048",
        };
        let edited_endpoint = format!("http://{upstream_address}/edited/v1");
        let edit = |reasoning: Value, api_key: Value| {
            json!({
                "id": custom.id, "name": EDITED_NAME, "model": EDITED_MODEL,
                "endpoint": edited_endpoint, "protocol": protocol,
                "context_tokens": 32768, "output_tokens": 4096,
                "reasoning": reasoning, "api_key": api_key,
            })
        };
        let mut approved = false;
        'terminal: loop {
            let batch = events.recv().await.unwrap();
            for event in batch {
                if let DomainEventKind::RuntimeRequestUpdated { request } = &event.event.kind
                    && request.thread_id == thread_id
                    && request.resolved_at.is_none()
                {
                    assert!(!output.exists(), "write happened before approval");
                    let (before, error) = call!("provider.listCustomModels", json!({}));
                    assert!(error.is_none());
                    let before = before.unwrap();
                    assert_eq!(before[0]["id"], custom.id);
                    assert_eq!(before[0]["reasoning"]["effort"], json!([effort]));
                    assert_eq!(
                        before[0]["endpoint"],
                        format!("http://{upstream_address}/gateway/v1/")
                    );
                    assert_eq!(before[0]["model"], MODEL);
                    assert_eq!(before[0]["has_api_key"], true);
                    assert!(before[0].get("api_key").is_none());
                    let (_, error) = call!(
                        "provider.updateCustomModel",
                        edit(
                            json!({"effort": ["default"]}),
                            json!({"entered": endpoint_state.edited_key})
                        )
                    );
                    let error = error.unwrap().message;
                    assert!(error.contains("reserved"), "{error}");
                    assert!(!error.contains(&endpoint_state.edited_key));
                    let (unchanged, _) = call!("provider.listCustomModels", json!({}));
                    assert_eq!(unchanged, Some(before));
                    let (result, error) = call!(
                        "provider.updateCustomModel",
                        edit(
                            new_reasoning.clone(),
                            json!({"entered": endpoint_state.edited_key})
                        )
                    );
                    assert!(error.is_none(), "{error:?}");
                    assert_eq!(result, Some(json!(custom.id)));
                    let (listed, _) = call!("provider.listCustomModels", json!({}));
                    let listed = listed.unwrap();
                    assert_eq!(listed[0]["name"], EDITED_NAME);
                    assert_eq!(listed[0]["model"], EDITED_MODEL);
                    assert_eq!(listed[0]["endpoint"], format!("{edited_endpoint}/"));
                    assert!(!listed.to_string().contains(&endpoint_state.edited_key));
                    assert_eq!(
                        runtime
                            .providers()
                            .into_iter()
                            .find(|provider| provider.instance_id == custom.id)
                            .unwrap()
                            .display_name,
                        EDITED_NAME
                    );
                    let refreshed = runtime
                        .provider_models(&custom.id, workspace.to_str().unwrap(), None)
                        .await
                        .unwrap();
                    assert!(
                        refreshed[0]
                            .reasoning_efforts
                            .iter()
                            .any(|choice| choice.id == next_effort)
                    );
                    assert!(
                        !refreshed[0]
                            .reasoning_efforts
                            .iter()
                            .any(|choice| choice.id == effort)
                    );
                    assert_eq!(refreshed[0].name, EDITED_NAME);
                    assert_eq!(endpoint_state.calls.load(Ordering::SeqCst), 2);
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
        for (index, next) in [None, Some(next_effort), None].into_iter().enumerate() {
            if let Some(next) = next {
                selection.options.insert("effort".into(), json!(next));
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
            }
            if index == 2 {
                // Keeping the saved key: the last turn still authenticates
                // with the key entered in the first edit.
                let (result, error) = call!(
                    "provider.updateCustomModel",
                    edit(json!({}), json!("saved"))
                );
                assert!(error.is_none(), "{error:?}");
                assert_eq!(result, Some(json!(custom.id)));
                let models = runtime
                    .provider_models(&custom.id, workspace.to_str().unwrap(), None)
                    .await
                    .unwrap();
                assert!(models[0].reasoning_efforts.is_empty());
            }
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
        assert_eq!(endpoint_state.calls.load(Ordering::SeqCst), 6);
        let state = runtime.load_thread(thread_id).await.unwrap();
        assert_eq!(
            state
                .messages
                .iter()
                .filter(|message| message.role == MessageRole::Assistant
                    && message.text.contains(REPLY))
                .count(),
            1,
            "ACP history replay duplicated messages in Meridian"
        );
        let edited: Vec<CustomModelInput> =
            serde_json::from_slice(&std::fs::read(data.path().join("custom-models.json")).unwrap())
                .unwrap();
        assert!(edited[0].api_key == endpoint_state.edited_key);
        assert_eq!(edited[0].id, custom.id);
        assert_eq!(
            edited[0].settings,
            CustomModelSettings {
                name: EDITED_NAME.into(),
                model: EDITED_MODEL.into(),
                endpoint: format!("{edited_endpoint}/"),
                reasoning: CustomReasoning::default(),
                ..custom.settings.clone()
            }
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(data.path().join("custom-models.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        socket.close(None).await.unwrap();
        transport.shutdown().await.unwrap();
        upstream.abort();
    })
    .await
    .expect("real custom coding-agent turn did not settle");
}

/// What the endpoint saw for one connection test.
#[derive(Debug, PartialEq)]
struct Probe {
    path: String,
    authorization: Option<String>,
    model: String,
}

/// Edits a saved model through the runtime and checks what each one tests
/// against, saves, and keeps across a restart. Runs without OpenCode: the
/// edit is saved whether or not the model has a running driver.
#[tokio::test]
async fn editing_a_saved_model_keeps_replaces_or_removes_its_key() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let probes = Arc::new(std::sync::Mutex::new(Vec::<Probe>::new()));
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let upstream = tokio::spawn(
            axum::serve(
                listener,
                Router::new()
                    .route(
                        "/{*operation}",
                        post(
                            |State(probes): State<Arc<std::sync::Mutex<Vec<Probe>>>>,
                             OriginalUri(uri): OriginalUri,
                             headers: HeaderMap,
                             Json(body): Json<Value>| async move {
                                probes.lock().unwrap().push(Probe {
                                    path: uri.path().to_owned(),
                                    authorization: headers
                                        .get(header::AUTHORIZATION)
                                        .map(|value| value.to_str().unwrap().to_owned()),
                                    model: body["model"].as_str().unwrap().to_owned(),
                                });
                                Json(json!({"choices": [{"message": {
                                    "role": "assistant", "content": "OK"
                                }}]}))
                            },
                        ),
                    )
                    .with_state(probes.clone()),
            )
            .into_future(),
        );
        let last_probe = || probes.lock().unwrap().pop().unwrap();

        let data = tempfile::tempdir().unwrap();
        let settings_path = data.path().join("custom-models.json");
        let saved_key = Uuid::new_v4().to_string();
        std::fs::write(
            &settings_path,
            json!([{
                "id": "team-coder", "name": "Team Coder", "model": "vendor/old",
                "endpoint": format!("http://{address}/old/v1"), "protocol": "open_ai",
                "api_key": saved_key, "context_tokens": 32768, "output_tokens": 4096,
            }])
            .to_string(),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&settings_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let open = || async {
            Runtime::with_workspace(
                Store::open_in_memory().await.unwrap(),
                ProviderRegistry::default(),
                data.path().into(),
                false,
            )
            .await
            .unwrap()
        };
        let saved_file = || -> Vec<CustomModelInput> {
            serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap()
        };

        let runtime = open().await;
        let original = SavedCustomModel {
            id: "team-coder".into(),
            settings: CustomModelSettings {
                name: "Team Coder".into(),
                model: "vendor/old".into(),
                endpoint: format!("http://{address}/old/v1/"),
                protocol: ModelProtocol::OpenAi,
                anthropic_bearer: false,
                context_tokens: 32768,
                output_tokens: 4096,
                reasoning: CustomReasoning::default(),
            },
            has_api_key: true,
        };
        let listed = runtime.list_custom_models().await.unwrap();
        assert_eq!(listed, std::slice::from_ref(&original));
        let wire = serde_json::to_value(&listed).unwrap();
        assert!(wire[0].get("api_key").is_none());
        assert!(wire[0].get("settings").is_none());
        assert!(!wire.to_string().contains(&saved_key));

        let edit = |api_key: ApiKey| CustomModelEdit {
            id: "team-coder".into(),
            settings: CustomModelSettings {
                name: "Team Coder 2".into(),
                model: "vendor/new".into(),
                endpoint: format!("http://{address}/new/v1/chat/completions"),
                context_tokens: 65536,
                output_tokens: 8192,
                reasoning: CustomReasoning {
                    effort: vec!["high".into()],
                    budgets: vec![],
                },
                ..original.settings.clone()
            },
            api_key,
        };
        let edited = CustomModelSettings {
            endpoint: format!("http://{address}/new/v1/"),
            ..edit(ApiKey::Saved).settings
        };
        let probe = |authorization: Option<&str>| Probe {
            path: "/new/v1/chat/completions".into(),
            authorization: authorization.map(str::to_owned),
            model: "vendor/new".into(),
        };

        // Testing an edit sends the saved key to the new endpoint and model,
        // and saves nothing.
        runtime
            .test_custom_model(edit(ApiKey::Saved))
            .await
            .unwrap();
        assert_eq!(last_probe(), probe(Some(&format!("Bearer {saved_key}"))));
        runtime
            .test_custom_model(edit(ApiKey::Keyless))
            .await
            .unwrap();
        assert_eq!(last_probe(), probe(None));
        let entered = Uuid::new_v4().to_string();
        runtime
            .test_custom_model(edit(ApiKey::Entered(entered.clone())))
            .await
            .unwrap();
        assert_eq!(last_probe(), probe(Some(&format!("Bearer {entered}"))));
        assert_eq!(
            runtime.list_custom_models().await.unwrap(),
            std::slice::from_ref(&original)
        );

        // A draft for a model that is not saved has no saved key to test with.
        let mut unsaved = edit(ApiKey::Saved);
        unsaved.id = "other-coder".into();
        let error = runtime
            .test_custom_model(unsaved.clone())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not saved"), "{error}");
        // Nor can it be edited, with or without a key.
        for api_key in [ApiKey::Saved, ApiKey::Keyless] {
            unsaved.api_key = api_key;
            let error = runtime
                .update_custom_model(unsaved.clone())
                .await
                .unwrap_err();
            assert!(error.to_string().contains("not saved"), "{error}");
        }

        // Rejected edits leave the saved file alone.
        let before = std::fs::read(&settings_path).unwrap();
        for invalid in [
            CustomModelSettings {
                endpoint: "http://models.example/v1".into(),
                ..edited.clone()
            },
            CustomModelSettings {
                model: "vendor model".into(),
                ..edited.clone()
            },
            CustomModelSettings {
                name: " ".into(),
                ..edited.clone()
            },
            CustomModelSettings {
                output_tokens: 65536,
                ..edited.clone()
            },
            CustomModelSettings {
                reasoning: CustomReasoning {
                    effort: vec![],
                    budgets: vec![2048],
                },
                ..edited.clone()
            },
        ] {
            let mut change = edit(ApiKey::Keyless);
            change.settings = invalid;
            assert!(runtime.update_custom_model(change).await.is_err());
        }
        let mut bad_key = edit(ApiKey::Entered(format!("{entered} ")));
        let error = runtime
            .update_custom_model(bad_key.clone())
            .await
            .unwrap_err();
        assert!(!error.to_string().contains(&entered));
        bad_key.api_key = ApiKey::Entered("x".repeat(8193));
        assert!(runtime.update_custom_model(bad_key).await.is_err());
        assert_eq!(std::fs::read(&settings_path).unwrap(), before);

        // Keep the saved key while changing everything else.
        assert_eq!(
            runtime
                .update_custom_model(edit(ApiKey::Saved))
                .await
                .unwrap(),
            "team-coder"
        );
        let file = saved_file();
        assert_eq!(file.len(), 1);
        assert!(file[0].api_key == saved_key);
        assert_eq!(file[0].settings, edited);
        // The saved file keeps its flat format.
        let raw: Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
        assert_eq!(raw[0]["model"], "vendor/new");
        assert!(raw[0].get("settings").is_none());
        assert_eq!(
            std::fs::metadata(&settings_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        // Replace the key; it survives a restart.
        let replaced = Uuid::new_v4().to_string();
        runtime
            .update_custom_model(edit(ApiKey::Entered(replaced.clone())))
            .await
            .unwrap();
        assert!(saved_file()[0].api_key == replaced);
        drop(runtime);
        let runtime = open().await;
        let restarted = SavedCustomModel {
            id: "team-coder".into(),
            settings: edited.clone(),
            has_api_key: true,
        };
        assert_eq!(
            runtime.list_custom_models().await.unwrap(),
            std::slice::from_ref(&restarted)
        );
        runtime
            .test_custom_model(edit(ApiKey::Saved))
            .await
            .unwrap();
        assert_eq!(last_probe(), probe(Some(&format!("Bearer {replaced}"))));
        // Saving the same settings again changes nothing.
        runtime
            .update_custom_model(edit(ApiKey::Saved))
            .await
            .unwrap();
        assert_eq!(
            runtime.list_custom_models().await.unwrap(),
            std::slice::from_ref(&restarted)
        );

        // Remove the key; the endpoint is then called without one.
        runtime
            .update_custom_model(edit(ApiKey::Keyless))
            .await
            .unwrap();
        assert!(saved_file()[0].api_key.is_empty());
        let raw: Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
        assert!(raw[0].get("api_key").is_none());
        drop(runtime);
        let runtime = open().await;
        assert_eq!(
            runtime.list_custom_models().await.unwrap(),
            [SavedCustomModel {
                has_api_key: false,
                ..restarted
            }]
        );
        runtime
            .test_custom_model(edit(ApiKey::Saved))
            .await
            .unwrap();
        assert_eq!(last_probe(), probe(None));
        assert!(probes.lock().unwrap().is_empty());
        upstream.abort();
    })
    .await
    .expect("custom model edits did not settle");
}
