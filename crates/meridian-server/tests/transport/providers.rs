use super::{TestSocket, call, read_envelope};
use futures_util::SinkExt;
use meridian_core::ids::ProjectId;
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::transport::{ServerEnvelope, TransportConfig, serve};
use meridian_server::{CreateProjectInput, Runtime};
use meridian_store::Store;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
async fn provider_list_and_models_describe_registered_providers() {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ReplayProvider::default()));
    let runtime = Runtime::new(store, providers).await.unwrap();
    let server = serve(
        runtime,
        TransportConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            auth_token: None,
        },
    )
    .await
    .unwrap();
    let (mut socket, _) = connect_async(format!("ws://{}/ws", server.local_addr()))
        .await
        .unwrap();
    let mut backlog = Vec::new();

    let listed = call(&mut socket, &mut backlog, "1", "provider.list", json!({})).await;
    assert_eq!(listed[0]["instance_id"], "replay");
    assert_eq!(listed[0]["display_name"], "Replay (offline)");
    assert_eq!(listed[0]["capabilities"]["interrupt"], true);

    let models = call(
        &mut socket,
        &mut backlog,
        "2",
        "provider.models",
        json!({ "provider_instance_id": "replay" }),
    )
    .await;
    assert_eq!(
        models,
        json!([{ "id": "replay-small", "name": "Replay small", "is_default": false }])
    );

    socket
        .send(Message::Text(
            json!({"id":"3","method":"provider.models","params":{"provider_instance_id":"ghost"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let error = loop {
        if let ServerEnvelope::Response { id, error, .. } = read_envelope(&mut socket).await
            && id == "3"
        {
            break error.expect("unknown provider must fail");
        }
    };
    assert!(error.message.contains("ghost"));
    server.shutdown().await.unwrap();
}

#[derive(Default)]
struct ChangingProvider {
    changes: std::sync::Mutex<Option<meridian_provider::ProviderChanges>>,
}

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for ChangingProvider {
    fn instance_id(&self) -> &str {
        "changing"
    }

    async fn start_turn(
        &self,
        _request: meridian_provider::ProviderTurnRequest,
        _events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        Err(meridian_provider::ProviderError::Runtime("unused".into()))
    }

    fn watch_changes(&self, changes: meridian_provider::ProviderChanges) {
        *self.changes.lock().unwrap() = Some(changes);
    }
}

#[tokio::test]
async fn websocket_clients_hear_when_a_provider_catalog_changes() {
    let provider = Arc::new(ChangingProvider::default());
    let mut providers = ProviderRegistry::default();
    providers.register(provider.clone());
    let runtime = Runtime::new(Store::open_in_memory().await.unwrap(), providers)
        .await
        .unwrap();
    let token = uuid::Uuid::new_v4().to_string();
    let server = serve(
        runtime,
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
        .json::<Value>()
        .await
        .unwrap();
    let (mut socket, _) = connect_async(format!(
        "ws://{address}/ws?ticket={}",
        ticket["ticket"].as_str().unwrap()
    ))
    .await
    .unwrap();
    call(
        &mut socket,
        &mut Vec::new(),
        "list",
        "provider.list",
        json!({}),
    )
    .await;

    provider.changes.lock().unwrap().as_ref().unwrap().notify();
    let changed = timeout(Duration::from_secs(60), async {
        loop {
            if let ServerEnvelope::ProviderChanged {
                provider_instance_id,
            } = read_envelope(&mut socket).await
            {
                return provider_instance_id;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(changed, "changing");
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn every_client_hears_of_projects_that_another_one_changes() {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ReplayProvider::default()));
    let runtime = Runtime::new(store, providers).await.unwrap();
    let token = "project-change-token";
    let server = serve(
        runtime.clone(),
        TransportConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            auth_token: Some(token.to_owned()),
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
        .json::<Value>()
        .await
        .unwrap();
    let ticket = ticket["ticket"].as_str().unwrap();
    let (mut socket, _) = connect_async(format!("ws://{address}/ws?ticket={ticket}"))
        .await
        .unwrap();
    let list = async |socket: &mut TestSocket, id: &str| {
        call(socket, &mut Vec::new(), id, "project.list", json!({})).await
    };
    assert_eq!(list(&mut socket, "before").await, json!([]));

    let hear = async |socket: &mut TestSocket| {
        timeout(Duration::from_secs(60), async {
            while read_envelope(socket).await != ServerEnvelope::ResyncRequired {}
        })
        .await
        .expect("the change was not announced");
    };
    let project_id = runtime
        .create_project(CreateProjectInput {
            project_id: ProjectId::new(),
            title: "Elsewhere".into(),
            workspace_root: "/tmp/elsewhere".into(),
        })
        .await
        .unwrap();
    hear(&mut socket).await;
    let listed = list(&mut socket, "created").await;
    assert_eq!(listed[0]["title"], "Elsewhere");

    runtime.delete_project(project_id).await.unwrap();
    hear(&mut socket).await;
    assert_eq!(list(&mut socket, "deleted").await, json!([]));
    server.shutdown().await.unwrap();
}
