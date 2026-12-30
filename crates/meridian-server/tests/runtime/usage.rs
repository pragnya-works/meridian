use super::agents::UsageProvider;
use super::{selection, wait_for_run_status};
use meridian_core::domain::{ContextUsage, InteractionMode, RunStatus, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::ProviderRegistry;
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use std::sync::Arc;
use tokio::time::{Duration, timeout};

#[tokio::test]
async fn context_usage_streams_as_thread_updates_and_survives_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state.sqlite");
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(UsageProvider));
    let runtime = Runtime::new(Store::open(&path).await.unwrap(), providers)
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Usage".to_owned(),
            workspace_root: temp.path().display().to_string(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Usage".to_owned(),
            model_selection: selection(),
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "measure".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();
    let created_at = runtime
        .load_thread(thread_id.clone())
        .await
        .unwrap()
        .thread
        .unwrap()
        .updated_at;

    let latest = ContextUsage::new(106_000, Some(250_000));
    let reports = timeout(Duration::from_secs(60), async {
        let mut reports = vec![];
        while reports.last() != Some(&latest) {
            let batch = events.recv().await.expect("event stream closed");
            reports.extend(batch.iter().filter_map(|stored| match &stored.event.kind {
                DomainEventKind::ThreadUpdated { thread } => thread.context_usage,
                _ => None,
            }));
        }
        reports
    })
    .await
    .expect("timed out waiting for usage reports");
    assert!(
        reports == [latest] || reports == [ContextUsage::new(40_000, Some(250_000)), latest],
        "{reports:?}"
    );
    let run_id = runtime.load_thread(thread_id.clone()).await.unwrap().runs[0]
        .id
        .clone();
    wait_for_run_status(&mut events, &run_id, RunStatus::Completed).await;
    drop(runtime);

    let reopened = Runtime::new(
        Store::open(&path).await.unwrap(),
        ProviderRegistry::default(),
    )
    .await
    .unwrap();
    let thread = reopened
        .load_thread(thread_id.clone())
        .await
        .unwrap()
        .thread
        .unwrap();
    assert_eq!(
        thread.context_usage,
        Some(ContextUsage::new(106_000, Some(250_000)))
    );
    assert_eq!(
        thread.updated_at, created_at,
        "usage does not reorder threads"
    );
    let listed = reopened.list_threads().await.unwrap();
    assert_eq!(listed[0].context_usage, thread.context_usage);
}
