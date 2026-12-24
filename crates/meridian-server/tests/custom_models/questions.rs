use super::model_api::{text_response, tool_response};
use super::{Events, MODEL, create_project, open};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use meridian_core::domain::{
    InteractionMode, ModelSelection, ProviderRequestKind, RunStatus, RuntimeMode, RuntimeRequest,
};
use meridian_core::ids::{MessageId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_core::user_input::{Answer, AnswerText, InputStatus, TextAnswer};
use meridian_server::custom_models::{
    CustomModelInput, CustomModelSettings, CustomReasoning, ModelProtocol,
};
use meridian_server::{CreateThreadInput, Runtime};
use meridian_store::Store;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

const DATABASE: &str = "Which database?";
const FEATURES: &str = "Which features?";
const CUSTOM_DATABASE: &str = "DuckDB";
const CUSTOM_FEATURE: &str = "Point-in-time recovery";
const DONE: &str = "The model received both answers.";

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
