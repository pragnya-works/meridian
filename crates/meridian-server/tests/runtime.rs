use meridian_core::domain::{InteractionMode, MessageRole, ModelSelection, RunStatus, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime};
use meridian_store::{Store, StoredEvent};
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::time::{Duration, timeout};

fn selection() -> ModelSelection {
    ModelSelection {
        provider_instance_id: "replay".to_owned(),
        model: Some("replay-small".to_owned()),
        options: Default::default(),
    }
}

async fn wait_for_run_status(
    events: &mut broadcast::Receiver<Vec<StoredEvent>>,
    run_id: &RunId,
    status: RunStatus,
) {
    timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Ok(batch) => {
                    let matched = batch.iter().any(|stored| match &stored.event.kind {
                        DomainEventKind::RunUpdated { run } => {
                            run.id == *run_id && run.status == status
                        }
                        _ => false,
                    });
                    if matched {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => panic!("event stream closed"),
            }
        }
    })
    .await
    .expect("timed out waiting for committed run status");
}

async fn replay_runtime() -> (Runtime, Store) {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ReplayProvider::default()));
    let runtime = Runtime::new(store.clone(), providers).await.unwrap();
    (runtime, store)
}

#[tokio::test]
async fn replay_prompt_streams_through_durable_runtime_end_to_end() {
    let (runtime, _store) = replay_runtime().await;
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Runtime test".to_owned(),
            workspace_root: "/tmp/meridian-runtime-test".to_owned(),
        })
        .await
        .unwrap();

    let thread_id = ThreadId::new();
    let message_id = MessageId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "End to end".to_owned(),
            model_selection: selection(),
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            initial_message: Some(MessageInput {
                message_id,
                text: "build the harness".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();

    let initial = runtime.load_thread(thread_id.clone()).await.unwrap();
    let run_id = initial.runs[0].id.clone();
    wait_for_run_status(&mut events, &run_id, RunStatus::Completed).await;

    let finished = runtime.load_thread(thread_id).await.unwrap();
    assert_eq!(finished.runs.len(), 1);
    assert_eq!(finished.runs[0].status, RunStatus::Completed);
    assert!(finished.runs[0].started_at.is_some());
    assert!(finished.runs[0].completed_at.is_some());
    assert_eq!(finished.messages.len(), 2);
    assert_eq!(finished.messages[0].role, MessageRole::User);
    let assistant = finished
        .messages
        .iter()
        .find(|message| message.role == MessageRole::Assistant)
        .expect("assistant message missing");
    assert_eq!(assistant.text, "Replay response to: build the harness");
    assert!(
        finished
            .turn_items
            .iter()
            .all(|item| item.status != meridian_core::domain::TurnItemStatus::Streaming)
    );
}

#[tokio::test]
async fn second_message_creates_second_run_and_completes_in_order() {
    let (runtime, _store) = replay_runtime().await;
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Runtime test".to_owned(),
            workspace_root: "/tmp/meridian-runtime-test".to_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Two turns".to_owned(),
            model_selection: selection(),
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            initial_message: None,
        })
        .await
        .unwrap();

    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "first".to_owned(),
        })
        .await
        .unwrap();
    let first_run = runtime.load_thread(thread_id.clone()).await.unwrap().runs[0]
        .id
        .clone();
    wait_for_run_status(&mut events, &first_run, RunStatus::Completed).await;

    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "second".to_owned(),
        })
        .await
        .unwrap();
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    assert_eq!(state.runs.len(), 2);
    assert_eq!(state.runs[1].ordinal, 2);
    let second_run = state.runs[1].id.clone();
    wait_for_run_status(&mut events, &second_run, RunStatus::Completed).await;

    let finished = runtime.load_thread(thread_id).await.unwrap();
    assert_eq!(finished.runs[0].status, RunStatus::Completed);
    assert_eq!(finished.runs[1].status, RunStatus::Completed);
    let replies = finished
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Assistant)
        .count();
    assert_eq!(replies, 2);
}

struct FailingProvider;

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for FailingProvider {
    fn instance_id(&self) -> &str {
        "failing"
    }

    async fn start_turn(
        &self,
        _request: meridian_provider::ProviderTurnRequest,
        _events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        Err(meridian_provider::ProviderError::Runtime(
            "process exited before turn start".to_owned(),
        ))
    }
}

#[tokio::test]
async fn provider_start_failure_marks_run_failed_instead_of_leaving_it_open() {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(FailingProvider));
    let runtime = Runtime::new(store, providers).await.unwrap();
    let mut events = runtime.subscribe_events();

    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Failure test".to_owned(),
            workspace_root: "/tmp/meridian-failure-test".to_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Failure path".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "failing".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "fail".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();

    let run_id = runtime.load_thread(thread_id.clone()).await.unwrap().runs[0]
        .id
        .clone();
    wait_for_run_status(&mut events, &run_id, RunStatus::Failed).await;
    let state = runtime.load_thread(thread_id).await.unwrap();
    assert_eq!(state.runs[0].status, RunStatus::Failed);
    assert!(
        state.runs[0]
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("process exited before turn start")
    );
}
