use super::Socket;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use meridian_provider::ProviderRegistry;
use meridian_server::Runtime;
use meridian_server::custom_models::{ApiKey, CustomModelEdit, CustomModelSettings, ModelProtocol};
use meridian_server::transport::ServerEnvelope;
use meridian_store::Store;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

pub(super) async fn listen(app: Router) -> (SocketAddr, JoinHandle<std::io::Result<()>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream = tokio::spawn(axum::serve(listener, app).into_future());
    (address, upstream)
}

pub(super) async fn open(data: &tempfile::TempDir) -> Runtime {
    Runtime::with_workspace(
        Store::open_in_memory().await.unwrap(),
        ProviderRegistry::default(),
        data.path().into(),
        false,
    )
    .await
    .unwrap()
}

pub(super) async fn strict_endpoint(
    State(key): State<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let openai = uri.path() == "/v1/chat/completions";
    let authorized = if openai {
        headers.get("authorization").and_then(|v| v.to_str().ok()) == Some(&format!("Bearer {key}"))
    } else {
        assert_eq!(uri.path(), "/v1/messages");
        assert_eq!(headers["anthropic-version"], "2023-06-01");
        headers.get("x-api-key").and_then(|v| v.to_str().ok()) == Some(&key)
    };
    assert_eq!(
        body["messages"],
        json!([{"role": "user", "content": "Reply with OK."}])
    );
    assert_eq!(body["stream"], false);
    if !authorized {
        return (StatusCode::UNAUTHORIZED, key).into_response();
    }
    match body["model"].as_str().unwrap() {
        "missing" => return StatusCode::NOT_FOUND.into_response(),
        "malformed" => return Json(json!({"ready": true})).into_response(),
        "vendor/model" => {}
        _ => panic!("unexpected model for test"),
    }
    if openai && body.get("max_completion_tokens").is_some() {
        assert_eq!(body["max_completion_tokens"], 64);
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"param": "max_completion_tokens"}})),
        )
            .into_response();
    }
    assert_eq!(body["max_tokens"], 64);
    Json(if openai {
        json!({"choices": [{"message": {"role": "assistant", "content": "OK"}}]})
    } else {
        json!({"type": "message", "role": "assistant", "content": [{"type": "text", "text": "OK"}]})
    })
    .into_response()
}

pub(super) async fn request(
    socket: &mut Socket,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let request = json!({"id": "request", "method": method, "params": params});
    socket
        .send(Message::Text(request.to_string().into()))
        .await
        .unwrap();
    loop {
        let message = socket
            .next()
            .await
            .expect("socket closed")
            .expect("socket error");
        let Message::Text(text) = message else {
            continue;
        };
        let ServerEnvelope::Response { result, error, .. } =
            serde_json::from_str(&text).expect("invalid server envelope")
        else {
            panic!("expected a response to {method}");
        };
        return match error {
            Some(error) => {
                assert!(result.is_none());
                Err(error.message)
            }
            None => Ok(result.expect("a response has a result or an error")),
        };
    }
}

pub(super) async fn probe_each_api(socket: &mut Socket, endpoint: &str, key: &str) {
    for protocol in [ModelProtocol::OpenAi, ModelProtocol::Anthropic] {
        for (model, use_key, expected_error) in [
            ("vendor/model", true, None),
            ("vendor/model", false, Some("rejected the API key")),
            ("missing", true, Some("was not found")),
            ("malformed", true, Some("selected API format")),
        ] {
            let input = CustomModelEdit {
                settings: CustomModelSettings {
                    model: model.into(),
                    protocol,
                    endpoint: endpoint.to_owned(),
                    ..CustomModelSettings::default()
                },
                api_key: if use_key {
                    ApiKey::Entered(key.to_owned())
                } else {
                    ApiKey::Keyless
                },
                ..CustomModelEdit::default()
            };
            let reply = request(socket, "provider.testCustomModel", json!(input)).await;
            match expected_error {
                Some(expected) => {
                    let message = reply.unwrap_err();
                    assert!(!message.contains(key));
                    assert!(message.contains(expected), "{message}");
                }
                None => assert_eq!(reply, Ok(json!(true))),
            }
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Probe {
    pub(super) path: String,
    pub(super) authorization: Option<String>,
    pub(super) model: String,
}

pub(super) type Probes = Arc<Mutex<Vec<Probe>>>;

pub(super) async fn recording_endpoint(
    State(probes): State<Probes>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    probes.lock().unwrap().push(Probe {
        path: uri.path().to_owned(),
        authorization: headers
            .get(header::AUTHORIZATION)
            .map(|value| value.to_str().unwrap().to_owned()),
        model: body["model"].as_str().unwrap().to_owned(),
    });
    Json(json!({"choices": [{"message": {"role": "assistant", "content": "OK"}}]}))
}
