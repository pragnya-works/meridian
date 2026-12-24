use super::relay::{Relay, Route, forward};
use super::settings::{CustomModelInput, CustomModelSettings, ModelProtocol};
use super::storage::{read_configs, relay_client, save_configs};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use reqwest::Url;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;
use uuid::Uuid;

fn model(endpoint: &str) -> CustomModelInput {
    CustomModelInput {
        id: "team-coder".into(),
        settings: CustomModelSettings {
            name: "Team Coder".into(),
            model: "vendor/model".into(),
            endpoint: endpoint.into(),
            context_tokens: 32768,
            output_tokens: 4096,
            ..CustomModelSettings::default()
        },
        ..CustomModelInput::default()
    }
}

#[test]
fn normalizes_supported_endpoint_forms() {
    for (protocol, input, base) in [
        (
            ModelProtocol::OpenAi,
            " https://models.example ",
            "https://models.example/v1/",
        ),
        (
            ModelProtocol::OpenAi,
            "https://models.example/gateway/v1/chat/completions/",
            "https://models.example/gateway/v1/",
        ),
        (
            ModelProtocol::Anthropic,
            "http://localhost:4000/v1/messages",
            "http://127.0.0.1:4000/v1/",
        ),
        (
            ModelProtocol::Anthropic,
            "http://[::1]:4000",
            "http://[::1]:4000/v1/",
        ),
    ] {
        let mut input = model(input);
        input.settings.protocol = protocol;
        assert_eq!(input.validate().unwrap().as_str(), base);
        assert_eq!(input.validate().unwrap().as_str(), base);
    }
}

#[test]
fn rejects_invalid_endpoints_ids_and_limits() {
    for endpoint in [
        "http://models.example/v1",
        "file:///v1",
        "https://user:password@models.example",
        "https://models.example?key=value",
        "https://models.example#fragment",
    ] {
        assert!(model(endpoint).validate().is_err(), "{endpoint}");
    }
    let mut input = model("https://models.example");
    for id in [
        "",
        "Team-Coder",
        "1team",
        "team/coder",
        "replay",
        "opencode",
    ] {
        input.id = id.into();
        assert!(input.validate().is_err(), "{id}");
    }
    input.id = "team-coder".into();
    for (context, output) in [(4096, 4096), (32768, 0), (10_000_001, 4096)] {
        input.settings.context_tokens = context;
        input.settings.output_tokens = output;
        assert!(input.validate().is_err(), "{context}, {output}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn settings_are_owner_only_even_after_replacement() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("custom-models.json");
    assert!(read_configs(&path).await.unwrap().is_empty());
    let mut input = model("https://models.example");
    input.api_key = Uuid::new_v4().to_string();
    save_configs(&path, vec![input.clone()]).unwrap();
    let saved = read_configs(&path).await.unwrap();
    assert!(saved[0].api_key == input.api_key);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(read_configs(&path).await.is_err());
    input.api_key.clear();
    save_configs(&path, vec![input]).unwrap();
    assert!(read_configs(&path).await.unwrap()[0].api_key.is_empty());
}

#[test]
fn legacy_settings_have_no_reasoning_and_choice_ids_are_validated() {
    let mut input: CustomModelInput = serde_json::from_value(json!({
        "id": "old-model", "name": "Old Model", "model": "vendor/model",
        "endpoint": "https://models.example", "protocol": "open_ai",
        "context_tokens": 32768, "output_tokens": 4096,
    }))
    .unwrap();
    assert!(input.validate().is_ok());
    assert!(
        input
            .settings
            .reasoning
            .variants(input.settings.protocol)
            .is_empty()
    );
    for effort in [
        vec!["default"],
        vec!["low", " low "],
        vec!["#bad"],
        vec![""],
    ] {
        input.settings.reasoning.effort = effort.into_iter().map(str::to_owned).collect();
        assert!(input.validate().is_err());
    }
    input.settings.reasoning.effort = vec!["vendor_deep".into()];
    input.settings.reasoning.budgets = vec![2048];
    assert!(input.validate().is_err());
    input.settings.protocol = ModelProtocol::Anthropic;
    for budgets in [vec![1023], vec![4096], vec![2048, 2048]] {
        input.settings.reasoning.budgets = budgets;
        assert!(input.validate().is_err());
    }
    input.settings.reasoning.effort = vec!["budget-2048".into()];
    input.settings.reasoning.budgets = vec![2048];
    assert!(input.validate().is_err());
    input.settings.reasoning.effort = vec!["high".into()];
    input.settings.reasoning.budgets = vec![1024, 4095];
    assert!(input.validate().is_ok());
}

#[tokio::test]
async fn relay_checks_route_and_model_and_does_not_follow_redirects() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let credential = format!("Bearer {}", Uuid::new_v4());
        let upstream_credential = credential.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let upstream_calls = calls.clone();
        let app = Router::new()
            .route(
                "/v1/messages",
                post(move |headers: HeaderMap| async move {
                    let call = upstream_calls.fetch_add(1, Ordering::Relaxed);
                    assert!(
                        headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            == Some(upstream_credential.as_str())
                    );
                    assert!(!headers.contains_key("x-api-key"));
                    assert_eq!(headers["anthropic-version"], "2023-06-01");
                    if call == 0 {
                        (StatusCode::UNAUTHORIZED, upstream_credential).into_response()
                    } else {
                        (
                            StatusCode::TEMPORARY_REDIRECT,
                            [(header::LOCATION, "/redirected")],
                        )
                            .into_response()
                    }
                }),
            )
            .route(
                "/redirected",
                post({
                    let calls = calls.clone();
                    move || async move {
                        calls.fetch_add(1, Ordering::Relaxed);
                        StatusCode::OK
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let upstream = tokio::spawn(axum::serve(listener, app).into_future());
        let route = |id: &str| {
            Arc::new(Route {
                id: id.into(),
                base: Url::parse(&format!("http://{address}/v1/")).unwrap(),
                protocol: ModelProtocol::Anthropic,
                model: "vendor/model".into(),
                key: Some(HeaderValue::from_str(&credential).unwrap()),
                anthropic_bearer: true,
            })
        };
        let relay = Arc::new(Relay {
            client: relay_client().unwrap(),
            routes: Mutex::default(),
        });
        let configured = route("configured");
        relay.insert(configured.clone()).await;
        let call = |id: &'static str, operation: &'static str, model: &'static str| {
            let headers = HeaderMap::from_iter([(
                header::AUTHORIZATION,
                HeaderValue::from_static("local-placeholder"),
            )]);
            forward(
                State(relay.clone()),
                Path((id.into(), operation.into())),
                headers,
                Bytes::from(json!({"model": model}).to_string()),
            )
        };
        for (id, operation, model, status) in [
            ("wrong", "messages", "vendor/model", StatusCode::NOT_FOUND),
            (
                "configured",
                "chat/completions",
                "vendor/model",
                StatusCode::NOT_FOUND,
            ),
            ("configured", "messages", "wrong", StatusCode::BAD_REQUEST),
            (
                "configured",
                "messages",
                "vendor/model",
                StatusCode::UNAUTHORIZED,
            ),
            (
                "configured",
                "messages",
                "vendor/model",
                StatusCode::BAD_GATEWAY,
            ),
        ] {
            let response = call(id, operation, model).await;
            assert_eq!(response.status(), status);
            let body = axum::body::to_bytes(response.into_body(), 2048)
                .await
                .unwrap();
            assert!(!String::from_utf8_lossy(&body).contains(&credential));
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        let replacement = route("replacement");
        relay.insert(replacement.clone()).await;
        assert_eq!(
            call("configured", "messages", "vendor/model")
                .await
                .status(),
            StatusCode::BAD_GATEWAY
        );
        drop(configured);
        assert_eq!(
            call("configured", "messages", "vendor/model")
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        relay.insert(route("next")).await;
        assert_eq!(
            relay.routes.lock().await.keys().collect::<Vec<_>>(),
            ["next", "replacement"]
        );
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        upstream.abort();
    })
    .await
    .expect("loopback relay test did not settle");
}
