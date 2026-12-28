use super::{call, selection};
use meridian_core::domain::{InteractionMode, RuntimeMode, Thread, ThreadState};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use serde_json::json;
use std::sync::Arc;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::connect_async;

#[tokio::test]
async fn a_fork_is_announced_as_one_new_thread_and_loads_with_its_history() {
    timeout(Duration::from_secs(20), async {
        let store = Store::open_in_memory().await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(ReplayProvider::default()));
        let runtime = Runtime::new(store, providers).await.unwrap();
        let (project_id, thread_id) = (ProjectId::new(), ThreadId::new());
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Forks".into(),
                workspace_root: std::env::temp_dir().display().to_string(),
            })
            .await
            .unwrap();
        let mut finished = runtime.subscribe_events();
        runtime
            .create_thread(CreateThreadInput {
                project_id,
                thread_id: thread_id.clone(),
                title: "Original".into(),
                model_selection: selection(),
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: Some(MessageInput {
                    message_id: MessageId::new(),
                    text: "hello".into(),
                    attachments: vec![],
                    output_schema: None,
                }),
            })
            .await
            .unwrap();
        let original = loop {
            let state = runtime.load_thread(thread_id.clone()).await.unwrap();
            if state.runs[0].status.is_terminal() {
                break state;
            }
            finished.recv().await.unwrap();
        };
        let server = serve(
            runtime.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: None,
            },
        )
        .await
        .unwrap();
        let url = format!("ws://{}/ws", server.local_addr());
        let (mut socket, _) = connect_async(url).await.unwrap();
        let mut events = vec![];
        let fork_id = ThreadId::new();
        let request = json!({
            "thread_id": thread_id,
            "fork_id": fork_id,
            "point": { "at": "after", "run_id": original.runs[0].id },
        });
        call(
            &mut socket,
            &mut events,
            "1",
            "thread.fork",
            request.clone(),
        )
        .await;
        let loaded = json!({ "thread_id": fork_id });
        let loaded = call(&mut socket, &mut events, "2", "thread.get", loaded).await;
        let fork: ThreadState = serde_json::from_value(loaded).unwrap();
        assert_eq!(fork.turn_items.len(), original.turn_items.len());

        let again = runtime.fork_thread(
            thread_id.clone(),
            fork_id.clone(),
            serde_json::from_value(request["point"].clone()).unwrap(),
        );
        assert!(again.await.is_err(), "a fork never replaces a thread");
        assert_eq!(runtime.load_thread(fork_id.clone()).await.unwrap(), fork);

        let listed = call(&mut socket, &mut events, "3", "thread.list", json!({})).await;
        let listed: Vec<Thread> = serde_json::from_value(listed).unwrap();
        let listed = listed.into_iter().find(|thread| thread.id == fork_id);
        assert_eq!(listed, fork.thread);
        let announced = events
            .iter()
            .filter(|stored| stored.event.thread_id == fork_id)
            .collect::<Vec<_>>();
        assert_eq!(announced.len(), 1, "{announced:?}");
        assert!(matches!(
            announced[0].event.kind,
            DomainEventKind::ThreadCreated { .. }
        ));
    })
    .await
    .unwrap();
}
