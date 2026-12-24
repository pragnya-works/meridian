use super::model_api::{text_response, tool_response};
use super::{EDITED_MODEL, FILE_CONTENTS, MODEL, REPLY, WRITTEN};
use axum::Json;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use meridian_server::custom_models::ModelProtocol;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) struct Endpoint {
    pub(super) protocol: ModelProtocol,
    pub(super) key: String,
    pub(super) edited_key: String,
    pub(super) file: String,
    pub(super) output: String,
    pub(super) calls: AtomicUsize,
}

pub(super) async fn endpoint(
    State(state): State<Arc<Endpoint>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let edited = assert_request(&state, &uri, &headers, &body);
    let Some(tools) = body["tools"].as_array() else {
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
