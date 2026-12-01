use meridian_core::domain::{
    InteractionMode, MessageRole, ModelSelection, RuntimeMode, ThreadState,
};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_provider::{
    ModelOption, ProviderDriver, ProviderError, ProviderEvent, ProviderRegistry,
    ProviderTurnRequest, ReplayProvider,
};
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{CreateThreadInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::{ClientCommand, UiClient};
use meridian_ui::model::{AppModel, ConnectionState, ModelCatalog, ThreadStatus};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// Drives the model the way the app does: apply each update, send follow-ups.
struct Harness {
    client: UiClient,
    model: AppModel,
}

impl Harness {
    fn send(&mut self, commands: impl IntoIterator<Item = ClientCommand>) {
        for command in commands {
            self.client.send(command);
        }
    }

    fn wait_until(&mut self, what: &str, done: impl Fn(&AppModel) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(&self.model) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let update = self
                .client
                .updates
                .recv_timeout(remaining)
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
            let follow_ups = self.model.apply(update);
            self.send(follow_ups);
        }
    }
}

fn final_reply(state: &ThreadState) -> Option<&str> {
    state
        .messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::Assistant)
        .map(|message| message.text.as_str())
}

struct GatedProvider(Mutex<Option<oneshot::Receiver<()>>>);

#[async_trait::async_trait]
impl ProviderDriver for GatedProvider {
    fn instance_id(&self) -> &str {
        "replay"
    }

    async fn list_models(&self, cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        ReplayProvider::default().list_models(cwd).await
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let thread_id = request.thread.id;
        let run_id = request.run.id;
        let message_id = MessageId::new();
        let send = |event| async {
            events
                .send(event)
                .await
                .map_err(|_| ProviderError::EventConsumerStopped)
        };
        send(ProviderEvent::TurnStarted {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        })
        .await?;
        send(ProviderEvent::AssistantDelta {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            message_id: message_id.clone(),
            text: "First chunk".to_owned(),
        })
        .await?;
        let gate = self.0.lock().unwrap().take().unwrap();
        gate.await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        send(ProviderEvent::AssistantDelta {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            message_id,
            text: ", final chunk".to_owned(),
        })
        .await?;
        send(ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status: meridian_core::orchestration::TerminalRunStatus::Completed,
            error: None,
        })
        .await
    }
}

#[test]
fn native_ui_receives_partial_text_without_waiting_for_turn_completion() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let nested = workspace.path().join("nested-repo");
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&nested)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(nested.join("existing.txt"), "existing source\n").unwrap();
    let (release, gate) = oneshot::channel();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let (orchestration, server) = runtime.block_on(async {
        let store = Store::open_in_memory().await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(GatedProvider(Mutex::new(Some(gate)))));
        let orchestration =
            Runtime::with_workspace(store, providers, data.path().to_owned(), false)
                .await
                .unwrap();
        let server = serve(
            orchestration.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("ui-test-token".to_owned()),
            },
        )
        .await
        .unwrap();
        (orchestration, server)
    });

    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let mut harness = Harness {
        client: UiClient::connect(
            format!("http://{}", server.local_addr()),
            "ui-test-token".to_owned(),
            Arc::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            }),
        ),
        model: AppModel::default(),
    };
    harness.wait_until("providers", |model| {
        model.connection == ConnectionState::Connected
            && model.providers.iter().any(|p| p.instance_id == "replay")
    });
    assert!(wakes.load(Ordering::Relaxed) > 0, "updates wake the UI");

    harness.send([ClientCommand::CreateProject {
        project_id: ProjectId::new(),
        title: "UI test".to_owned(),
        workspace_root: workspace.path().to_string_lossy().into_owned(),
    }]);
    harness.wait_until("project", |model| model.selected_project.is_some());

    let load_models = harness.model.ensure_models("replay", None);
    harness.send(load_models);
    harness.wait_until("models", |model| {
        matches!(model.models("replay"), Some(ModelCatalog::Ready(models)) if models[0].id == "replay-small")
    });

    // Select before the create commits: the load may race the creation event.
    let thread_id = ThreadId::new();
    harness.send([ClientCommand::CreateThread(Box::new(CreateThreadInput {
        thread_id: thread_id.clone(),
        project_id: harness.model.selected_project.clone().unwrap(),
        title: "UI thread".to_owned(),
        model_selection: ModelSelection {
            provider_instance_id: "replay".to_owned(),
            model: Some("replay-small".to_owned()),
            options: Default::default(),
        },
        runtime_mode: RuntimeMode::FullAccess,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        initial_message: None,
    }))]);
    let load = harness.model.select_thread(thread_id.clone());
    harness.send(load);
    harness.wait_until("thread", |model| {
        model
            .thread
            .as_ref()
            .is_some_and(|state| state.thread.is_some())
            && model.threads.iter().any(|thread| thread.id == thread_id)
    });

    let sent = Instant::now();
    harness.send([ClientCommand::SendMessage {
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: "hello from the native client".to_owned(),
    }]);
    harness.wait_until("first chunk while the provider is blocked", |model| {
        model.thread.as_ref().and_then(final_reply) == Some("First chunk")
            && model
                .thread
                .as_ref()
                .is_some_and(|state| state.active_run().is_some())
    });
    eprintln!("native client saw the first chunk in {:?}", sent.elapsed());
    assert!(!data.path().join("checkpoints").exists());
    release.send(()).unwrap();

    harness.wait_until("reply", |model| {
        model.thread.as_ref().and_then(final_reply) == Some("First chunk, final chunk")
            && model.thread_status(&thread_id) == ThreadStatus::Idle
            && model
                .thread
                .as_ref()
                .is_some_and(|state| state.runs.iter().all(|run| run.status.is_terminal()))
    });

    let server_state = runtime
        .block_on(orchestration.load_thread(thread_id))
        .unwrap();
    assert_eq!(
        harness.model.thread.as_ref(),
        Some(&server_state),
        "incremental events converge on the server projection"
    );

    assert!(server_state.checkpoints.is_empty());
    drop(harness);
    runtime.block_on(server.shutdown()).unwrap();
}
