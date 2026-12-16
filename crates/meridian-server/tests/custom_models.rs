#![cfg(unix)]

use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use futures_util::{SinkExt, StreamExt};
use meridian_core::domain::{
    InteractionMode, MessageRole, ModelSelection, PermissionDecision, ProviderRequestKind,
    RunStatus, RuntimeMode, RuntimeRequest,
};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_core::user_input::{Answer, AnswerText, InputStatus, TextAnswer};
use meridian_provider::ProviderRegistry;
use meridian_server::custom_models::{
    CustomModelInput, CustomModelSettings, CustomReasoning, ModelProtocol,
};
use meridian_server::transport::{ServerEnvelope, TransportConfig, TransportHandle, serve};
use meridian_server::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime, UpdateThreadInput,
};
use meridian_store::{Store, StoredEvent};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};
use uuid::Uuid;

#[path = "support/model_api.rs"]
mod model_api;
use model_api::{text_response, tool_response};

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
    let edited = assert_request(&state, &uri, &headers, &body);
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
    assert_reasoning(state.protocol, step, &body);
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
            assert_eq!(
                tokio::fs::read_to_string(&state.output).await.unwrap(),
                WRITTEN
            );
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

/// Checks where a model call went and how it authenticated, and returns
/// whether it used the edited settings.
fn assert_request(state: &Endpoint, uri: &Uri, headers: &HeaderMap, body: &Value) -> bool {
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
    edited
}

/// Each model call carries the reasoning settings chosen for its turn.
fn assert_reasoning(protocol: ModelProtocol, step: usize, body: &Value) {
    match (protocol, step) {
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

const DATABASE: &str = "Which database?";
const FEATURES: &str = "Which features?";
const CUSTOM_DATABASE: &str = "DuckDB";
const CUSTOM_FEATURE: &str = "Point-in-time recovery";
const DONE: &str = "The model received both answers.";

/// Asks two questions, then checks that the tool result carries the answers.
async fn question_endpoint(Json(body): Json<Value>) -> Response {
    let Some(tools) = body["tools"].as_array() else {
        return text_response(ModelProtocol::OpenAi, "Database choices");
    };
    assert!(
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "question")
    );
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
}

#[tokio::test]
#[ignore = "requires OpenCode 2.x; use cargo test -p meridian-server --test custom_models -- --ignored"]
async fn custom_model_answers_opencode_questions() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream = tokio::spawn(
        axum::serve(
            listener,
            Router::new().route("/v1/chat/completions", post(question_endpoint)),
        )
        .into_future(),
    );
    tokio::time::timeout(Duration::from_secs(30), answer_questions(address))
        .await
        .expect("real custom-model question did not settle");
    upstream.abort();
}

async fn answer_questions(address: std::net::SocketAddr) {
    let data = tempfile::tempdir().unwrap();
    let workspace = data.path().join("workspace");
    tokio::fs::create_dir(&workspace).await.unwrap();
    let runtime = open(Store::open_in_memory().await.unwrap(), data.path()).await;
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
    let project_id = create_project(&runtime, &workspace, "Local question test").await;
    let thread_id = ThreadId::new();
    let events = runtime.subscribe_events();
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
                text: "Before doing any work, ask which database to use and wait for my reply."
                    .into(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();
    answer_until_done(&runtime, &thread_id, events).await;
    let state = runtime.load_thread(thread_id).await.unwrap();
    assert_eq!(state.runtime_requests.len(), 1);
    assert_eq!(
        state.runtime_requests[0].input_status,
        Some(InputStatus::Sent)
    );
    assert!(
        state
            .messages
            .iter()
            .any(|message| message.text.contains(DONE))
    );
    let events = serde_json::to_string(&runtime.events_after(0, 500).await.unwrap()).unwrap();
    assert!(!events.contains(CUSTOM_DATABASE));
    assert!(!events.contains(CUSTOM_FEATURE));
    assert!(
        !state
            .turn_items
            .iter()
            .any(|item| item.title.as_deref() == Some("question")),
        "the question card should replace the linked tool card"
    );
}

/// Answers the one question form, and waits for the turn to complete.
async fn answer_until_done(runtime: &Runtime, thread_id: &ThreadId, mut events: Events) {
    let mut answered = false;
    let mut tool_output = None;
    loop {
        for event in events.recv().await.unwrap() {
            match event.event.kind {
                DomainEventKind::TurnItemUpdated { item }
                    if item.title.as_deref() == Some("question") =>
                {
                    tool_output = item.text.or(tool_output);
                }
                DomainEventKind::RuntimeRequestUpdated { request }
                    if request.resolved_at.is_none() =>
                {
                    assert!(!answered);
                    answer(runtime, thread_id, request).await;
                    answered = true;
                }
                DomainEventKind::RunUpdated { run } if !run.status.is_active() => {
                    assert!(
                        answered,
                        "OpenCode ended with {:?} before showing a question: {:?}; tool output: {tool_output:?}",
                        run.status, run.error
                    );
                    assert_eq!(run.status, RunStatus::Completed, "{:?}", run.error);
                    return;
                }
                _ => {}
            }
        }
    }
}

async fn answer(runtime: &Runtime, thread_id: &ThreadId, request: RuntimeRequest) {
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
            Some(
                [
                    (
                        database.id.clone(),
                        Answer {
                            choices: vec![],
                            text: Some(AnswerText(CUSTOM_DATABASE.into())),
                        },
                    ),
                    (
                        features.id.clone(),
                        Answer {
                            choices: vec![0],
                            text: Some(AnswerText(CUSTOM_FEATURE.into())),
                        },
                    ),
                ]
                .into(),
            ),
        )
        .await
        .unwrap();
}

type Events = tokio::sync::broadcast::Receiver<Vec<StoredEvent>>;

async fn open(store: Store, data: &Path) -> Runtime {
    Runtime::with_workspace(store, ProviderRegistry::default(), data.into(), false)
        .await
        .unwrap()
}

async fn create_project(runtime: &Runtime, workspace: &Path, title: &str) -> ProjectId {
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: title.into(),
            workspace_root: workspace.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    project_id
}

/// The reasoning effort each protocol starts with and is edited to.
struct Efforts {
    first: &'static str,
    budgets: Vec<u32>,
    next: &'static str,
    new_reasoning: Value,
}

impl Efforts {
    fn of(protocol: ModelProtocol) -> Self {
        match protocol {
            ModelProtocol::OpenAi => Self {
                first: "vendor_deep",
                budgets: vec![],
                next: "vendor_fast",
                new_reasoning: json!({"effort": ["vendor_fast"]}),
            },
            ModelProtocol::Anthropic => Self {
                first: "high",
                budgets: vec![2048],
                next: "budget-2048",
                new_reasoning: json!({"budgets": [2048]}),
            },
        }
    }
}

/// One custom model taking turns against the local endpoint.
struct Session {
    data: tempfile::TempDir,
    workspace: PathBuf,
    output: PathBuf,
    state: Arc<Endpoint>,
    upstream_address: std::net::SocketAddr,
    upstream: JoinHandle<std::io::Result<()>>,
    custom: CustomModelInput,
    efforts: Efforts,
}

impl Session {
    async fn start(protocol: ModelProtocol) -> Self {
        let data = tempfile::tempdir().unwrap();
        let workspace = data.path().join("workspace");
        tokio::fs::create_dir(&workspace).await.unwrap();
        let file = workspace.join("example.txt");
        let output = workspace.join("written.txt");
        tokio::fs::write(&file, FILE_CONTENTS).await.unwrap();
        let state = Arc::new(Endpoint {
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
                    .with_state(state.clone()),
            )
            .into_future(),
        );
        let efforts = Efforts::of(protocol);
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
                    effort: vec![efforts.first.into()],
                    budgets: efforts.budgets.clone(),
                },
            },
            api_key: state.key.clone(),
        };
        Self {
            data,
            workspace,
            output,
            state,
            upstream_address,
            upstream,
            custom,
            efforts,
        }
    }

    fn calls(&self) -> usize {
        self.state.calls.load(Ordering::SeqCst)
    }

    fn edited_endpoint(&self) -> String {
        format!("http://{}/edited/v1", self.upstream_address)
    }

    /// The `provider.updateCustomModel` params for the edit.
    fn edit(&self, reasoning: Value, api_key: Value) -> Value {
        json!({
            "id": self.custom.id, "name": EDITED_NAME, "model": EDITED_MODEL,
            "endpoint": self.edited_endpoint(), "protocol": self.state.protocol,
            "context_tokens": 32768, "output_tokens": 4096,
            "reasoning": reasoning, "api_key": api_key,
        })
    }

    /// Adds the model, then restarts so the turns run on the saved copy.
    async fn add_and_restart(&self) -> Runtime {
        let store = Store::open_in_memory().await.unwrap();
        let runtime = open(store.clone(), self.data.path()).await;
        assert_eq!(
            runtime.add_custom_model(self.custom.clone()).await.unwrap(),
            self.custom.id
        );
        assert!(runtime.add_custom_model(self.custom.clone()).await.is_err());
        drop(runtime);
        open(store, self.data.path()).await
    }

    /// Checks the model offers its reasoning choices, and returns its ID.
    async fn assert_offered(&self, runtime: &Runtime) -> String {
        let provider = runtime
            .providers()
            .into_iter()
            .find(|provider| provider.instance_id == self.custom.id)
            .unwrap();
        assert!(provider.capabilities.approvals);
        let models = runtime
            .provider_models(&self.custom.id, self.workspace.to_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].name, self.custom.settings.name);
        let mut expected_choices = vec![self.efforts.first, "default"];
        if self.state.protocol == ModelProtocol::Anthropic {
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
        assert_eq!(self.calls(), 0);
        models[0].id.clone()
    }

    /// Starts the first turn, which asks approval before it writes.
    async fn start_turn(&self, runtime: &Runtime, selection: ModelSelection) -> (ThreadId, Events) {
        let project_id = create_project(runtime, &self.workspace, "Endpoint test").await;
        let thread_id = ThreadId::new();
        let events = runtime.subscribe_events();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Custom endpoint turn".into(),
                model_selection: selection,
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
        (thread_id, events)
    }

    /// Edits the model while the turn waits for approval, approves it, and
    /// waits for the turn to complete.
    async fn edit_during_approval(
        &self,
        runtime: &Runtime,
        settings: &mut Settings,
        thread_id: &ThreadId,
        mut events: Events,
    ) {
        let mut approved = false;
        'terminal: loop {
            for event in events.recv().await.unwrap() {
                if let DomainEventKind::RuntimeRequestUpdated { request } = &event.event.kind
                    && request.thread_id == *thread_id
                    && request.resolved_at.is_none()
                {
                    assert!(
                        !tokio::fs::try_exists(&self.output).await.unwrap(),
                        "write happened before approval"
                    );
                    self.edit_model(runtime, settings).await;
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
                    && run.thread_id == *thread_id
                    && !run.status.is_active()
                {
                    assert_eq!(
                        run.status,
                        RunStatus::Completed,
                        "{:?}; upstream calls: {}",
                        run.error,
                        self.calls()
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
        assert_eq!(self.calls(), 3);
    }

    /// A reserved effort is refused; the real edit then takes effect.
    async fn edit_model(&self, runtime: &Runtime, settings: &mut Settings) {
        let (before, error) = settings.list().await;
        assert!(error.is_none());
        let before = before.unwrap();
        assert_eq!(before[0]["id"], self.custom.id);
        assert_eq!(
            before[0]["reasoning"]["effort"],
            json!([self.efforts.first])
        );
        assert_eq!(
            before[0]["endpoint"],
            format!("http://{}/gateway/v1/", self.upstream_address)
        );
        assert_eq!(before[0]["model"], MODEL);
        assert_eq!(before[0]["has_api_key"], true);
        assert!(before[0].get("api_key").is_none());
        let entered = json!({"entered": self.state.edited_key});
        let (_, error) = settings
            .update(self.edit(json!({"effort": ["default"]}), entered.clone()))
            .await;
        let error = error.unwrap().message;
        assert!(error.contains("reserved"), "{error}");
        assert!(!error.contains(&self.state.edited_key));
        let (unchanged, _) = settings.list().await;
        assert_eq!(unchanged, Some(before));
        let (result, error) = settings
            .update(self.edit(self.efforts.new_reasoning.clone(), entered))
            .await;
        assert!(error.is_none(), "{error:?}");
        assert_eq!(result, Some(json!(self.custom.id)));
        let (listed, _) = settings.list().await;
        let listed = listed.unwrap();
        assert_eq!(listed[0]["name"], EDITED_NAME);
        assert_eq!(listed[0]["model"], EDITED_MODEL);
        assert_eq!(
            listed[0]["endpoint"],
            format!("{}/", self.edited_endpoint())
        );
        assert!(!listed.to_string().contains(&self.state.edited_key));
        self.assert_edit_applied(runtime).await;
    }

    async fn assert_edit_applied(&self, runtime: &Runtime) {
        assert_eq!(
            runtime
                .providers()
                .into_iter()
                .find(|provider| provider.instance_id == self.custom.id)
                .unwrap()
                .display_name,
            EDITED_NAME
        );
        let refreshed = runtime
            .provider_models(&self.custom.id, self.workspace.to_str().unwrap(), None)
            .await
            .unwrap();
        let offers = |id: &str| {
            refreshed[0]
                .reasoning_efforts
                .iter()
                .any(|choice| choice.id == id)
        };
        assert!(offers(self.efforts.next));
        assert!(!offers(self.efforts.first));
        assert_eq!(refreshed[0].name, EDITED_NAME);
        assert_eq!(self.calls(), 2);
    }

    /// Three later turns: on the edit, on its new effort, and after an edit
    /// that keeps the saved key.
    async fn follow_up_turns(
        &self,
        runtime: &Runtime,
        settings: &mut Settings,
        thread_id: &ThreadId,
        mut selection: ModelSelection,
    ) {
        for (index, next) in [None, Some(self.efforts.next), None]
            .into_iter()
            .enumerate()
        {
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
                self.drop_reasoning(runtime, settings).await;
            }
            acknowledge(runtime, thread_id).await;
        }
        assert_eq!(self.calls(), 6);
        let state = runtime.load_thread(thread_id.clone()).await.unwrap();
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
    }

    /// Keeping the saved key: the last turn still authenticates with the key
    /// entered in the first edit.
    async fn drop_reasoning(&self, runtime: &Runtime, settings: &mut Settings) {
        let (result, error) = settings.update(self.edit(json!({}), json!("saved"))).await;
        assert!(error.is_none(), "{error:?}");
        assert_eq!(result, Some(json!(self.custom.id)));
        let models = runtime
            .provider_models(&self.custom.id, self.workspace.to_str().unwrap(), None)
            .await
            .unwrap();
        assert!(models[0].reasoning_efforts.is_empty());
    }

    async fn assert_saved_edit(&self) {
        let path = self.data.path().join("custom-models.json");
        let edited: Vec<CustomModelInput> =
            serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        assert!(edited[0].api_key == self.state.edited_key);
        assert_eq!(edited[0].id, self.custom.id);
        assert_eq!(
            edited[0].settings,
            CustomModelSettings {
                name: EDITED_NAME.into(),
                model: EDITED_MODEL.into(),
                endpoint: format!("{}/", self.edited_endpoint()),
                reasoning: CustomReasoning::default(),
                ..self.custom.settings.clone()
            }
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = tokio::fs::metadata(&path)
            .await
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

async fn acknowledge(runtime: &Runtime, thread_id: &ThreadId) {
    let mut events = runtime.subscribe_events();
    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "Please acknowledge.".into(),
        })
        .await
        .unwrap();
    loop {
        for event in events.recv().await.unwrap() {
            if let DomainEventKind::RunUpdated { run } = event.event.kind
                && run.thread_id == *thread_id
                && !run.status.is_active()
            {
                assert_eq!(run.status, RunStatus::Completed, "{:?}", run.error);
                return;
            }
        }
    }
}

type Reply = (Option<Value>, Option<meridian_server::transport::WireError>);

/// The settings calls, made over an authenticated websocket.
struct Settings {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    transport: TransportHandle,
}

impl Settings {
    async fn connect(runtime: Runtime) -> Self {
        let token = Uuid::new_v4().to_string();
        let transport = serve(
            runtime,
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
        let (socket, _) = connect_async(format!(
            "ws://{address}/ws?ticket={}",
            ticket["ticket"].as_str().unwrap()
        ))
        .await
        .unwrap();
        Self { socket, transport }
    }

    async fn call(&mut self, method: &str, params: Value) -> Reply {
        let request = json!({"id": "settings", "method": method, "params": params});
        self.socket
            .send(Message::Text(request.to_string().into()))
            .await
            .unwrap();
        loop {
            let message = self.socket.next().await.unwrap().unwrap();
            if let Message::Text(text) = message
                && let ServerEnvelope::Response { result, error, .. } =
                    serde_json::from_str(&text).unwrap()
            {
                return (result, error);
            }
        }
    }

    async fn list(&mut self) -> Reply {
        self.call("provider.listCustomModels", json!({})).await
    }

    async fn update(&mut self, params: Value) -> Reply {
        self.call("provider.updateCustomModel", params).await
    }

    async fn close(mut self) {
        self.socket.close(None).await.unwrap();
        self.transport.shutdown().await.unwrap();
    }
}

async fn exercise(protocol: ModelProtocol) {
    tokio::time::timeout(Duration::from_secs(55), async {
        let session = Session::start(protocol).await;
        let runtime = session.add_and_restart().await;
        let model = session.assert_offered(&runtime).await;
        let selection = ModelSelection {
            provider_instance_id: session.custom.id.clone(),
            model: Some(model),
            options: [("effort".into(), json!(session.efforts.first))].into(),
        };
        let (thread_id, events) = session.start_turn(&runtime, selection.clone()).await;
        let mut settings = Settings::connect(runtime.clone()).await;
        session
            .edit_during_approval(&runtime, &mut settings, &thread_id, events)
            .await;
        session
            .follow_up_turns(&runtime, &mut settings, &thread_id, selection)
            .await;
        session.assert_saved_edit().await;
        settings.close().await;
        session.upstream.abort();
    })
    .await
    .expect("real custom coding-agent turn did not settle");
}
