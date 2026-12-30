use super::agents::{ClosingProvider, FailingProvider, PermissionProbeProvider};
use super::{replay_runtime, selection, wait_for_run_status};
use meridian_core::domain::{InteractionMode, MessageRole, ModelSelection, RunStatus, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime, UpdateThreadInput,
};
use meridian_store::Store;
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::time::{Duration, timeout};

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
            worktree_isolation: false,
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
            worktree_isolation: false,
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
            worktree_isolation: false,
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

#[tokio::test]
async fn approval_required_permission_is_durable_and_resolves_the_waiting_provider() {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(PermissionProbeProvider));
    let runtime = Runtime::new(store, providers).await.unwrap();
    let mut events = runtime.subscribe_events();

    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Permission test".to_owned(),
            workspace_root: "/tmp/meridian-permission-test".to_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Permission thread".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "permission-probe".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::ApprovalRequired,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "needs permission".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();

    let (request_id, run_id) = timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await {
                Ok(batch) => {
                    if let Some(found) = batch.iter().find_map(|stored| match &stored.event.kind {
                        DomainEventKind::RuntimeRequestUpdated { request }
                            if request.resolved_at.is_none() =>
                        {
                            Some((request.id.clone(), request.run_id.clone().unwrap()))
                        }
                        _ => None,
                    }) {
                        break found;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => panic!("event stream closed"),
            }
        }
    })
    .await
    .expect("permission request was not committed");

    let pending = runtime.load_thread(thread_id.clone()).await.unwrap();
    assert_eq!(pending.runtime_requests.len(), 1);
    assert!(pending.runtime_requests[0].resolved_at.is_none());
    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "Follow up after approval".into(),
        })
        .await
        .unwrap();
    let pending = runtime.load_thread(thread_id.clone()).await.unwrap();
    assert_eq!(pending.runs[1].status, RunStatus::Queued);
    assert!(pending.runtime_requests[0].resolved_at.is_none());
    runtime
        .cancel_queued_run(thread_id.clone(), pending.runs[1].id.clone())
        .await
        .unwrap();

    runtime
        .resolve_permission(
            thread_id.clone(),
            request_id,
            meridian_core::domain::PermissionDecision::Accept,
        )
        .await
        .unwrap();
    wait_for_run_status(&mut events, &run_id, RunStatus::Completed).await;
    let finished = runtime.load_thread(thread_id).await.unwrap();
    assert!(finished.runtime_requests[0].resolved_at.is_some());
    assert_eq!(
        finished.runtime_requests[0].decision,
        Some(meridian_core::domain::PermissionDecision::Accept)
    );
    assert_eq!(finished.runs[0].status, RunStatus::Completed);
}

#[tokio::test]
async fn provider_switch_releases_the_old_session_and_runs_on_the_new_provider() {
    let store = Store::open_in_memory().await.unwrap();
    let (closed_tx, mut closed) = tokio::sync::mpsc::unbounded_channel();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ClosingProvider {
        inner: ReplayProvider::default(),
        closed: closed_tx,
    }));
    providers.register(Arc::new(ReplayProvider::with_instance_id("second")));
    let runtime = Runtime::new(store, providers).await.unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Switch".to_owned(),
            workspace_root: "/tmp/meridian-runtime-test".to_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Switching".to_owned(),
            model_selection: selection(),
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: None,
        })
        .await
        .unwrap();

    let accepted = runtime
        .update_thread(UpdateThreadInput {
            thread_id: thread_id.clone(),
            title: Some("Switched".to_owned()),
            model_selection: Some(ModelSelection {
                provider_instance_id: "second".to_owned(),
                model: None,
                options: Default::default(),
            }),
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: None,
        })
        .await
        .unwrap();
    assert!(!accepted.duplicate);
    let released = timeout(Duration::from_secs(60), closed.recv())
        .await
        .expect("old provider session was not released");
    assert_eq!(released, Some(thread_id.clone()));

    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "after switch".to_owned(),
        })
        .await
        .unwrap();
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    assert_eq!(state.thread.as_ref().unwrap().title, "Switched");
    let run_id = state.runs[0].id.clone();
    wait_for_run_status(&mut events, &run_id, RunStatus::Completed).await;

    runtime
        .set_thread_archived(thread_id.clone(), true)
        .await
        .unwrap();
    let archived = runtime.list_threads().await.unwrap();
    assert!(archived[0].archived_at.is_some());
    let refused = runtime
        .dispatch_message(DispatchMessageInput {
            thread_id,
            message_id: MessageId::new(),
            text: "archived".to_owned(),
        })
        .await;
    assert!(refused.unwrap_err().to_string().contains("archived"));
}
