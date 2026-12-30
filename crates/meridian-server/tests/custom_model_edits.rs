#![cfg(unix)]

#[path = "custom_model_edits/endpoint.rs"]
mod endpoint;

use axum::Router;
use axum::routing::post;
use endpoint::{
    Probe, Probes, listen, open, probe_each_api, recording_endpoint, request, strict_endpoint,
};
use meridian_server::Runtime;
use meridian_server::custom_models::{
    ApiKey, CustomModelEdit, CustomModelInput, CustomModelSettings, CustomReasoning, ModelProtocol,
    SavedCustomModel,
};
use meridian_server::transport::{TransportConfig, serve};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use uuid::Uuid;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn refuse_edits(socket: &mut Socket, endpoint: &str, key: &str) {
    let unsaved = CustomModelEdit {
        id: "missing-model".into(),
        settings: CustomModelSettings {
            name: "Missing".into(),
            model: "vendor/model".into(),
            endpoint: endpoint.to_owned(),
            context_tokens: 32768,
            output_tokens: 4096,
            ..CustomModelSettings::default()
        },
        api_key: ApiKey::Entered(key.to_owned()),
    };
    for (params, expected) in [
        (serde_json::to_value(unsaved).unwrap(), "not saved"),
        (
            json!({"id": "missing-model", "api_key": {"entered": key}}),
            "Invalid custom-model settings.",
        ),
    ] {
        let message = request(socket, "provider.updateCustomModel", params)
            .await
            .unwrap_err();
        assert!(!message.contains(key));
        assert!(message.contains(expected), "{message}");
    }
}

#[tokio::test]
async fn custom_model_probe_validates_both_apis_without_saving() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let key = Uuid::new_v4().to_string();
        let app = Router::new()
            .route("/v1/{*operation}", post(strict_endpoint))
            .with_state(key.clone());
        let (upstream_address, upstream) = listen(app).await;
        let endpoint = format!("http://{upstream_address}/v1");
        let data = tempfile::tempdir().unwrap();
        let runtime = open(&data).await;
        let token = Uuid::new_v4().to_string();
        let server = serve(
            runtime.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some(token.clone()),
            },
        )
        .await
        .unwrap();
        let address = server.local_addr();
        let ticket = reqwest::Client::new()
            .post(format!("http://{address}/auth/tickets"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        let (mut socket, _) = connect_async(format!(
            "ws://{address}/ws?ticket={}",
            ticket["ticket"].as_str().unwrap()
        ))
        .await
        .unwrap();
        probe_each_api(&mut socket, &endpoint, &key).await;
        refuse_edits(&mut socket, &endpoint, &key).await;
        assert!(runtime.providers().is_empty());
        assert!(!data.path().join("custom-models.json").exists());
        socket.close(None).await.unwrap();
        server.shutdown().await.unwrap();
        upstream.abort();
    })
    .await
    .expect("connection probe did not settle");
}

struct Saved {
    data: tempfile::TempDir,
    settings_path: PathBuf,
    address: SocketAddr,
    key: String,
    original: SavedCustomModel,
    probes: Probes,
    upstream: JoinHandle<std::io::Result<()>>,
}

impl Saved {
    async fn new() -> Self {
        let probes = Probes::default();
        let app = Router::new()
            .route("/{*operation}", post(recording_endpoint))
            .with_state(probes.clone());
        let (address, upstream) = listen(app).await;
        let data = tempfile::tempdir().unwrap();
        let settings_path = data.path().join("custom-models.json");
        let key = Uuid::new_v4().to_string();
        let file = json!([{
            "id": "team-coder", "name": "Team Coder", "model": "vendor/old",
            "endpoint": format!("http://{address}/old/v1"), "protocol": "open_ai",
            "api_key": key, "context_tokens": 32768, "output_tokens": 4096,
        }]);
        tokio::fs::write(&settings_path, file.to_string())
            .await
            .unwrap();
        tokio::fs::set_permissions(&settings_path, std::fs::Permissions::from_mode(0o600))
            .await
            .unwrap();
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
        Self {
            data,
            settings_path,
            address,
            key,
            original,
            probes,
            upstream,
        }
    }

    fn edit(&self, api_key: ApiKey) -> CustomModelEdit {
        CustomModelEdit {
            id: "team-coder".into(),
            settings: CustomModelSettings {
                name: "Team Coder 2".into(),
                model: "vendor/new".into(),
                endpoint: format!("http://{}/new/v1/chat/completions", self.address),
                context_tokens: 65536,
                output_tokens: 8192,
                reasoning: CustomReasoning {
                    effort: vec!["high".into()],
                    budgets: vec![],
                },
                ..self.original.settings.clone()
            },
            api_key,
        }
    }

    fn edited(&self) -> CustomModelSettings {
        CustomModelSettings {
            endpoint: format!("http://{}/new/v1/", self.address),
            ..self.edit(ApiKey::Saved).settings
        }
    }

    async fn bytes(&self) -> Vec<u8> {
        tokio::fs::read(&self.settings_path).await.unwrap()
    }

    async fn configs(&self) -> Vec<CustomModelInput> {
        serde_json::from_slice(&self.bytes().await).unwrap()
    }

    async fn assert_probe(&self, runtime: &Runtime, api_key: ApiKey, sent: Option<&str>) {
        runtime.test_custom_model(self.edit(api_key)).await.unwrap();
        assert_eq!(
            self.probes.lock().unwrap().pop().unwrap(),
            Probe {
                path: "/new/v1/chat/completions".into(),
                authorization: sent.map(|key| format!("Bearer {key}")),
                model: "vendor/new".into(),
            }
        );
    }
}

async fn test_without_saving(saved: &Saved, runtime: &Runtime) {
    let listed = runtime.list_custom_models().await.unwrap();
    assert_eq!(listed, std::slice::from_ref(&saved.original));
    let wire = serde_json::to_value(&listed).unwrap();
    assert!(wire[0].get("api_key").is_none());
    assert!(wire[0].get("settings").is_none());
    assert!(!wire.to_string().contains(&saved.key));

    saved
        .assert_probe(runtime, ApiKey::Saved, Some(&saved.key))
        .await;
    saved.assert_probe(runtime, ApiKey::Keyless, None).await;
    let entered = Uuid::new_v4().to_string();
    saved
        .assert_probe(runtime, ApiKey::Entered(entered.clone()), Some(&entered))
        .await;
    assert_eq!(
        runtime.list_custom_models().await.unwrap(),
        std::slice::from_ref(&saved.original)
    );
}

async fn refuse_unsaved_model(saved: &Saved, runtime: &Runtime) {
    let mut unsaved = saved.edit(ApiKey::Saved);
    unsaved.id = "other-coder".into();
    let error = runtime
        .test_custom_model(unsaved.clone())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("not saved"), "{error}");
    for api_key in [ApiKey::Saved, ApiKey::Keyless] {
        unsaved.api_key = api_key;
        let error = runtime
            .update_custom_model(unsaved.clone())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not saved"), "{error}");
    }
}

async fn refuse_invalid_edits(saved: &Saved, runtime: &Runtime) {
    let before = saved.bytes().await;
    let edited = saved.edited();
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
        let mut change = saved.edit(ApiKey::Keyless);
        change.settings = invalid;
        assert!(runtime.update_custom_model(change).await.is_err());
    }
    let entered = Uuid::new_v4().to_string();
    let mut bad_key = saved.edit(ApiKey::Entered(format!("{entered} ")));
    let error = runtime
        .update_custom_model(bad_key.clone())
        .await
        .unwrap_err();
    assert!(!error.to_string().contains(&entered));
    bad_key.api_key = ApiKey::Entered("x".repeat(8193));
    assert!(runtime.update_custom_model(bad_key).await.is_err());
    assert_eq!(saved.bytes().await, before);
}

async fn keep_key(saved: &Saved, runtime: &Runtime) {
    assert_eq!(
        runtime
            .update_custom_model(saved.edit(ApiKey::Saved))
            .await
            .unwrap(),
        "team-coder"
    );
    let file = saved.configs().await;
    assert_eq!(file.len(), 1);
    assert!(file[0].api_key == saved.key);
    assert_eq!(file[0].settings, saved.edited());
    let raw: Value = serde_json::from_slice(&saved.bytes().await).unwrap();
    assert_eq!(raw[0]["model"], "vendor/new");
    assert!(raw[0].get("settings").is_none());
    let mode = tokio::fs::metadata(&saved.settings_path)
        .await
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

async fn replace_key(saved: &Saved, runtime: Runtime) -> (Runtime, SavedCustomModel) {
    let replaced = Uuid::new_v4().to_string();
    runtime
        .update_custom_model(saved.edit(ApiKey::Entered(replaced.clone())))
        .await
        .unwrap();
    assert!(saved.configs().await[0].api_key == replaced);
    drop(runtime);
    let runtime = open(&saved.data).await;
    let restarted = SavedCustomModel {
        id: "team-coder".into(),
        settings: saved.edited(),
        has_api_key: true,
    };
    assert_eq!(
        runtime.list_custom_models().await.unwrap(),
        std::slice::from_ref(&restarted)
    );
    saved
        .assert_probe(&runtime, ApiKey::Saved, Some(&replaced))
        .await;
    runtime
        .update_custom_model(saved.edit(ApiKey::Saved))
        .await
        .unwrap();
    assert_eq!(
        runtime.list_custom_models().await.unwrap(),
        std::slice::from_ref(&restarted)
    );
    (runtime, restarted)
}

async fn remove_key(saved: &Saved, runtime: Runtime, restarted: SavedCustomModel) {
    runtime
        .update_custom_model(saved.edit(ApiKey::Keyless))
        .await
        .unwrap();
    assert!(saved.configs().await[0].api_key.is_empty());
    let raw: Value = serde_json::from_slice(&saved.bytes().await).unwrap();
    assert!(raw[0].get("api_key").is_none());
    drop(runtime);
    let runtime = open(&saved.data).await;
    assert_eq!(
        runtime.list_custom_models().await.unwrap(),
        [SavedCustomModel {
            has_api_key: false,
            ..restarted
        }]
    );
    saved.assert_probe(&runtime, ApiKey::Saved, None).await;
}

#[tokio::test]
async fn editing_a_saved_model_keeps_replaces_or_removes_its_key() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let saved = Saved::new().await;
        let runtime = open(&saved.data).await;
        test_without_saving(&saved, &runtime).await;
        refuse_unsaved_model(&saved, &runtime).await;
        refuse_invalid_edits(&saved, &runtime).await;
        keep_key(&saved, &runtime).await;
        let (runtime, restarted) = replace_key(&saved, runtime).await;
        remove_key(&saved, runtime, restarted).await;
        assert!(saved.probes.lock().unwrap().is_empty());
        saved.upstream.abort();
    })
    .await
    .expect("custom model edits did not settle");
}
