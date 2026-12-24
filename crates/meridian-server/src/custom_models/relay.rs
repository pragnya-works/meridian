use super::settings::{CustomModelInput, ModelProtocol};
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use reqwest::{Client, Url};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

pub(super) struct Relay {
    pub(super) client: Client,
    pub(super) routes: Mutex<BTreeMap<String, std::sync::Weak<Route>>>,
}

impl Relay {
    pub(super) async fn insert(&self, route: Arc<Route>) {
        let mut routes = self.routes.lock().await;
        routes.retain(|_, route| route.strong_count() > 0);
        routes.insert(route.id.clone(), Arc::downgrade(&route));
    }
}

pub(super) struct Route {
    pub(super) id: String,
    pub(super) base: Url,
    pub(super) protocol: ModelProtocol,
    pub(super) model: String,
    pub(super) key: Option<HeaderValue>,
    pub(super) anthropic_bearer: bool,
}

impl Route {
    pub(super) fn new(input: &CustomModelInput, base: Url) -> Result<Self, String> {
        let settings = &input.settings;
        let key = if input.api_key.is_empty() {
            None
        } else {
            let value = if settings.protocol == ModelProtocol::OpenAi || settings.anthropic_bearer {
                format!("Bearer {}", input.api_key)
            } else {
                input.api_key.clone()
            };
            let mut value = HeaderValue::from_str(&value).map_err(|_| "Invalid API key.")?;
            value.set_sensitive(true);
            Some(value)
        };
        Ok(Self {
            id: Uuid::new_v4().simple().to_string(),
            base,
            protocol: settings.protocol,
            model: settings.model.clone(),
            key,
            anthropic_bearer: settings.anthropic_bearer,
        })
    }

    pub(super) async fn probe(&self, client: &Client) -> Result<(), String> {
        let (operation, limit) = match self.protocol {
            ModelProtocol::OpenAi => ("chat/completions", "max_completion_tokens"),
            ModelProtocol::Anthropic => ("messages", "max_tokens"),
        };
        let mut payload = json!({
            "model": self.model,
            "messages": [{"role": "user", "content": "Reply with OK."}],
            "stream": false,
        });
        payload[limit] = json!(64);
        let request = |body: &Value| {
            self.request(
                client,
                operation,
                &HeaderMap::new(),
                Bytes::from(body.to_string()),
            )
        };
        let mut response = request(&payload)?
            .send()
            .await
            .map_err(upstream_unreachable)?;
        if self.protocol == ModelProtocol::OpenAi
            && matches!(
                response.status(),
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
            )
        {
            let status = response.status();
            let error = probe_json(response).await;
            if error
                .as_ref()
                .ok()
                .and_then(|body| body.pointer("/error/param"))
                .and_then(Value::as_str)
                != Some(limit)
            {
                return Err(upstream_error(status).1.into());
            }
            payload
                .as_object_mut()
                .expect("probe payload is an object")
                .remove(limit);
            payload["max_tokens"] = json!(64);
            response = request(&payload)?
                .send()
                .await
                .map_err(upstream_unreachable)?;
        }
        if !response.status().is_success() {
            return Err(upstream_error(response.status()).1.into());
        }
        let body = probe_json(response).await?;
        let valid = match self.protocol {
            ModelProtocol::OpenAi => {
                body.pointer("/choices/0/message/role")
                    .and_then(Value::as_str)
                    == Some("assistant")
                    && body
                        .pointer("/choices/0/message/content")
                        .is_some_and(|content| {
                            content.is_string()
                                || (content.is_null()
                                    && body
                                        .pointer("/choices/0/finish_reason")
                                        .and_then(Value::as_str)
                                        == Some("length"))
                        })
            }
            ModelProtocol::Anthropic => {
                body.get("type").and_then(Value::as_str) == Some("message")
                    && body.get("role").and_then(Value::as_str) == Some("assistant")
                    && body.get("content").is_some_and(Value::is_array)
            }
        };
        if !valid || body.get("error").is_some_and(|error| !error.is_null()) {
            return Err(
                "The endpoint did not return a response in the selected API format.".into(),
            );
        }
        Ok(())
    }

    fn request(
        &self,
        client: &Client,
        operation: &str,
        headers: &HeaderMap,
        body: Bytes,
    ) -> Result<reqwest::RequestBuilder, &'static str> {
        let url = self
            .base
            .join(operation)
            .map_err(|_| "Invalid upstream operation.")?;
        let mut request = client
            .post(url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body);
        if let Some(accept) = headers.get(header::ACCEPT) {
            request = request.header(header::ACCEPT, accept);
        }
        if self.protocol == ModelProtocol::Anthropic {
            request = request.header("anthropic-version", "2023-06-01");
            if let Some(beta) = headers.get("anthropic-beta") {
                request = request.header("anthropic-beta", beta);
            }
        }
        if let Some(key) = &self.key {
            let name = if self.protocol == ModelProtocol::Anthropic && !self.anthropic_bearer {
                "x-api-key"
            } else {
                "authorization"
            };
            request = request.header(name, key);
        }
        Ok(request)
    }
}

const INVALID_PROBE: &str = "The endpoint did not return a response in the selected API format.";

async fn probe_json(mut response: reqwest::Response) -> Result<Value, &'static str> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(upstream_unreachable)? {
        if bytes.len() + chunk.len() > 256 * 1024 {
            return Err("The endpoint returned too much data for a connection test.");
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| INVALID_PROBE)
}

fn upstream_unreachable(_: reqwest::Error) -> &'static str {
    "Could not reach the configured model endpoint."
}

fn upstream_error(status: StatusCode) -> (StatusCode, &'static str) {
    match status.as_u16() {
        401 | 403 => (
            status,
            "The endpoint rejected the API key or access to the model.",
        ),
        404 => (status, "The endpoint or configured model was not found."),
        429 => (status, "The endpoint rate limit was reached."),
        300..=399 => (
            StatusCode::BAD_GATEWAY,
            "The endpoint redirected the request. Configure the final URL.",
        ),
        _ => (status, "The endpoint rejected the model request."),
    }
}

pub(super) async fn forward(
    State(relay): State<Arc<Relay>>,
    Path((id, operation)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(route) = relay
        .routes
        .lock()
        .await
        .get(&id)
        .and_then(|route| route.upgrade())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match (route.protocol, operation.as_str()) {
        (ModelProtocol::OpenAi, "chat/completions")
        | (ModelProtocol::Anthropic, "messages" | "messages/count_tokens") => {}
        _ => return StatusCode::NOT_FOUND.into_response(),
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return failure(StatusCode::BAD_REQUEST, "Invalid model request.");
    };
    if payload.get("model").and_then(Value::as_str) != Some(&route.model) {
        return failure(
            StatusCode::BAD_REQUEST,
            "The agent requested a different model than configured.",
        );
    }
    let request = match route.request(&relay.client, &operation, &headers, body) {
        Ok(request) => request,
        Err(message) => return failure(StatusCode::BAD_GATEWAY, message),
    };
    let upstream = match request.send().await {
        Ok(upstream) => upstream,
        Err(error) => return failure(StatusCode::BAD_GATEWAY, upstream_unreachable(error)),
    };
    let status = upstream.status();
    if !status.is_success() {
        let (status, message) = upstream_error(status);
        return failure(status, message);
    }
    let content_type = upstream.headers().get(header::CONTENT_TYPE).cloned();
    let mut response = (status, Body::from_stream(upstream.bytes_stream())).into_response();
    if let Some(content_type) = content_type {
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, content_type);
    }
    response
}

fn failure(status: StatusCode, message: &'static str) -> Response {
    (
        status,
        Json(json!({"type": "error", "error": {"type": "api_error", "message": message}})),
    )
        .into_response()
}
