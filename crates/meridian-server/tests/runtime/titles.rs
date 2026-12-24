use super::agents::{HeldTurnProvider, TitleProbeProvider};
use super::{replay_runtime, selection, wait_for_run_status};
use meridian_core::domain::{InteractionMode, RunStatus, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime};
use meridian_store::{Store, StoredEvent};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::broadcast;
use tokio::time::{Duration, timeout};

async fn title_probe_runtime(probe: Arc<TitleProbeProvider>) -> Runtime {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(probe);
    Runtime::new(store, providers).await.unwrap()
}

pub(super) async fn create_title_probe_thread(
    runtime: &Runtime,
    prompt: &str,
) -> (ThreadId, RunId) {
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Title probe".to_owned(),
            workspace_root: "/tmp/meridian-title-probe".to_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: meridian_core::title::derive_title(prompt),
            model_selection: selection(),
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: prompt.to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    (thread_id, state.runs[0].id.clone())
}

async fn dispatch_and_wait(
    runtime: &Runtime,
    events: &mut broadcast::Receiver<Vec<StoredEvent>>,
    thread_id: &ThreadId,
    text: &str,
) {
    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: text.to_owned(),
        })
        .await
        .unwrap();
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    let run_id = state.runs.last().unwrap().id.clone();
    wait_for_run_status(events, &run_id, RunStatus::Completed).await;
}

async fn wait_for_thread_title(
    events: &mut broadcast::Receiver<Vec<StoredEvent>>,
    thread_id: &ThreadId,
    expected: &str,
) {
    timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Ok(batch) => {
                    let matched = batch.iter().any(|stored| match &stored.event.kind {
                        DomainEventKind::ThreadUpdated { thread } => {
                            thread.id == *thread_id && thread.title == expected
                        }
                        DomainEventKind::ThreadCreated { thread } => {
                            thread.id == *thread_id && thread.title == expected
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
    .expect("timed out waiting for generated thread title");
}

#[tokio::test]
async fn automatic_titles_are_generated_outside_the_turn_and_refresh_at_checkpoints() {
    let (runtime, _store) = replay_runtime().await;
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Title test".to_owned(),
            workspace_root: "/tmp/meridian-title-test".to_owned(),
        })
        .await
        .unwrap();

    let thread_id = ThreadId::new();
    let first_prompt = "build the durable runtime harness";
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: meridian_core::title::derive_title(first_prompt),
            model_selection: selection(),
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: first_prompt.to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();

    let initial = runtime.load_thread(thread_id.clone()).await.unwrap();
    let initial_updated_at = initial.thread.as_ref().unwrap().updated_at;
    wait_for_thread_title(
        &mut events,
        &thread_id,
        "Replay: build the durable runtime harness",
    )
    .await;
    let titled = runtime.load_thread(thread_id.clone()).await.unwrap();
    let thread = titled.thread.as_ref().unwrap();
    assert_eq!(thread.title_state.generated_revision, 1);
    assert_eq!(thread.updated_at, initial_updated_at);

    for text in [
        "add transport coverage",
        "rename threads from the whole conversation",
    ] {
        runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: thread_id.clone(),
                message_id: MessageId::new(),
                text: text.to_owned(),
            })
            .await
            .unwrap();
        let state = runtime.load_thread(thread_id.clone()).await.unwrap();
        let run_id = state.runs.last().unwrap().id.clone();
        wait_for_run_status(&mut events, &run_id, RunStatus::Completed).await;
    }
    wait_for_thread_title(
        &mut events,
        &thread_id,
        "Replay: rename threads from the whole conversation",
    )
    .await;
    let retitled = runtime.load_thread(thread_id).await.unwrap();
    let thread = retitled.thread.as_ref().unwrap();
    assert_eq!(thread.title_state.generated_revision, 3);
    assert_eq!(thread.updated_at, initial_updated_at);
}

#[tokio::test]
async fn first_title_is_generated_while_the_opening_turn_is_still_running() {
    let provider = Arc::new(HeldTurnProvider::new());
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(provider.clone());
    let runtime = Runtime::new(store, providers).await.unwrap();
    let mut events = runtime.subscribe_events();
    let prompt = "investigate the noisy regression";
    let (thread_id, first_run) = create_title_probe_thread(&runtime, prompt).await;

    wait_for_run_status(&mut events, &first_run, RunStatus::Running).await;
    wait_for_thread_title(
        &mut events,
        &thread_id,
        "Replay: investigate the noisy regression",
    )
    .await;
    let state = runtime.load_thread(thread_id).await.unwrap();
    assert_eq!(state.runs[0].status, RunStatus::Running);
    assert_eq!(
        state
            .thread
            .as_ref()
            .unwrap()
            .title_state
            .generated_revision,
        1
    );

    provider.release.notify_one();
    wait_for_run_status(&mut events, &first_run, RunStatus::Completed).await;
}

#[tokio::test]
async fn title_provider_failure_is_retried_once_inside_the_durable_job() {
    let probe = Arc::new(TitleProbeProvider {
        replay: ReplayProvider::default(),
        calls: AtomicUsize::new(0),
        called: tokio::sync::Notify::new(),
        fail_first: true,
        garbage_first: false,
    });
    let runtime = title_probe_runtime(probe.clone()).await;
    let mut events = runtime.subscribe_events();
    let (thread_id, _) = create_title_probe_thread(&runtime, "build resilient title jobs").await;
    wait_for_thread_title(
        &mut events,
        &thread_id,
        "Replay: build resilient title jobs",
    )
    .await;
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    let state = runtime.load_thread(thread_id).await.unwrap();
    assert_eq!(state.thread.unwrap().title_state.generated_revision, 1);
}

#[tokio::test]
async fn invalid_generated_titles_are_dropped_and_later_checkpoints_recover() {
    let probe = Arc::new(TitleProbeProvider {
        replay: ReplayProvider::default(),
        calls: AtomicUsize::new(0),
        called: tokio::sync::Notify::new(),
        fail_first: false,
        garbage_first: true,
    });
    let runtime = title_probe_runtime(probe.clone()).await;
    let mut events = runtime.subscribe_events();
    let (thread_id, first_run) =
        create_title_probe_thread(&runtime, "investigate title output").await;
    wait_for_run_status(&mut events, &first_run, RunStatus::Completed).await;
    timeout(Duration::from_secs(5), probe.called.notified())
        .await
        .expect("timed out waiting for the first title attempt");
    dispatch_and_wait(&runtime, &mut events, &thread_id, "narrow the failure case").await;
    dispatch_and_wait(
        &runtime,
        &mut events,
        &thread_id,
        "recover with a clean title",
    )
    .await;
    wait_for_thread_title(
        &mut events,
        &thread_id,
        "Replay: recover with a clean title",
    )
    .await;
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    let state = runtime.load_thread(thread_id).await.unwrap();
    let thread = state.thread.unwrap();
    assert_eq!(thread.title_state.generated_revision, 3);
    assert_eq!(thread.title, "Replay: recover with a clean title");
}
