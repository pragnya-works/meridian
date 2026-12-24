use meridian_core::domain::{
    ContextUsage, InteractionMode, MessageRole, ModelSelection, RunStatus, RuntimeMode,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::{ProviderDriver, ProviderRegistry, ReplayProvider};
use meridian_server::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime, UpdateThreadInput,
};
use meridian_store::{Store, StoredEvent};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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

struct TitleProbeProvider {
    replay: ReplayProvider,
    calls: AtomicUsize,
    called: tokio::sync::Notify,
    fail_first: bool,
    garbage_first: bool,
}

#[async_trait::async_trait]
impl ProviderDriver for TitleProbeProvider {
    fn instance_id(&self) -> &str {
        "replay"
    }

    fn descriptor(&self) -> meridian_provider::ProviderDescriptor {
        self.replay.descriptor()
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        self.replay.start_turn(request, events).await
    }

    async fn answer_isolated_prompt(
        &self,
        request: meridian_provider::IsolatedPrompt,
    ) -> Result<Option<String>, meridian_provider::ProviderError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        self.called.notify_one();
        if self.fail_first && call == 1 {
            return Err(meridian_provider::ProviderError::Runtime(
                "transient title provider failure".to_owned(),
            ));
        }
        if self.garbage_first && call == 1 {
            return Ok(Some("Title: \n".to_owned()));
        }
        self.replay.answer_isolated_prompt(request).await
    }
}

struct HeldTurnProvider {
    replay: ReplayProvider,
    release: tokio::sync::Notify,
}

impl HeldTurnProvider {
    fn new() -> Self {
        Self {
            replay: ReplayProvider::default(),
            release: tokio::sync::Notify::new(),
        }
    }
}

#[async_trait::async_trait]
impl ProviderDriver for HeldTurnProvider {
    fn instance_id(&self) -> &str {
        "replay"
    }

    fn descriptor(&self) -> meridian_provider::ProviderDescriptor {
        self.replay.descriptor()
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        let thread_id = request.thread.id;
        let run_id = request.run.id;
        events
            .send(meridian_provider::ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        self.release.notified().await;
        events
            .send(meridian_provider::ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: meridian_core::orchestration::TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        Ok(())
    }

    async fn answer_isolated_prompt(
        &self,
        request: meridian_provider::IsolatedPrompt,
    ) -> Result<Option<String>, meridian_provider::ProviderError> {
        self.replay.answer_isolated_prompt(request).await
    }
}

async fn title_probe_runtime(probe: Arc<TitleProbeProvider>) -> Runtime {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(probe);
    Runtime::new(store, providers).await.unwrap()
}

async fn create_title_probe_thread(runtime: &Runtime, prompt: &str) -> (ThreadId, RunId) {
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

#[tokio::test]
async fn restart_preserves_the_queue_and_does_not_replay_an_in_flight_turn() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use chrono::Utc;
    use meridian_core::domain::{Attachment, Project};
    use meridian_core::ids::CommandId;
    use meridian_core::orchestration::{OrchestrationCommand, Orchestrator};
    use meridian_core::user_input::{Answer, AnswerText, InputStatus};
    use meridian_server::attachments::AttachmentUpload;
    use sha2::{Digest, Sha256};

    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("state.sqlite");
    let store = Store::open(&path).await.unwrap();
    let project_id = ProjectId::new();
    let thread_id = ThreadId::new();
    let now = Utc::now();
    store
        .upsert_project(Project {
            id: project_id.clone(),
            title: "Recovery".into(),
            workspace_root: data.path().display().to_string(),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();
    let seed = async |command: OrchestrationCommand| {
        let state = store.load_thread(thread_id.clone()).await.unwrap();
        let decision = Orchestrator::decide(&state, &command, Utc::now()).unwrap();
        store.append_command(command, decision).await.unwrap()
    };
    seed(OrchestrationCommand::ThreadCreate {
        command_id: CommandId::new(),
        project_id,
        thread_id: thread_id.clone(),
        title: "After restart".into(),
        model_selection: selection(),
        runtime_mode: RuntimeMode::FullAccess,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        initial_message: Some(MessageInput {
            message_id: MessageId::new(),
            text: "already sent to provider".into(),
            attachments: vec![],
            output_schema: None,
        }),
    })
    .await;
    let queued = DispatchMessageInput {
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: "still waiting".into(),
    };
    let file = b"%PDF-1.4\n% queued attachment fixture\n";
    let attachment = || AttachmentUpload {
        name: "queued.pdf".into(),
        data_base64: STANDARD.encode(file),
    };
    let command = OrchestrationCommand::MessageDispatch {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        message_id: queued.message_id.clone(),
        text: queued.text.clone(),
        attachments: vec![Attachment {
            name: "queued.pdf".into(),
            size: file.len(),
            media_type: "application/pdf".into(),
            sha256: hex::encode(Sha256::digest(file)),
        }],
        output_schema: None,
    };
    let state = store.load_thread(thread_id.clone()).await.unwrap();
    let decision = Orchestrator::decide(&state, &command, Utc::now()).unwrap();
    let receipt = store
        .append_command_with_files(command, decision, vec![file.to_vec()])
        .await
        .unwrap();
    let state = store.load_thread(thread_id.clone()).await.unwrap();
    let first = state.runs[0].id.clone();
    let second = state.runs[1].id.clone();
    let claimed = store.claim_effects(64).await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].run_id.as_ref(), Some(&first));
    seed(OrchestrationCommand::ProviderTurnPreparing {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: first.clone(),
    })
    .await;
    seed(OrchestrationCommand::ProviderTurnStarted {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: first.clone(),
    })
    .await;
    let uncertain_message = MessageId::new();
    seed(OrchestrationCommand::MessageSteer {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        message_id: uncertain_message.clone(),
        text: "unconfirmed steer".into(),
        attachments: vec![],
        target_run_id: first.clone(),
    })
    .await;
    let claimed = store.claim_effects(64).await.unwrap();
    let [steer_job] = claimed.as_slice() else {
        panic!("expected only the steering request")
    };
    let steering_run = steer_job.run_id.clone().unwrap();
    seed(OrchestrationCommand::ProviderSteerStarted {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: steering_run.clone(),
        target_run_id: first.clone(),
    })
    .await;
    // The crashed host had one unanswered card and another answer committed
    // to the outbox but not yet sent. Neither can be replayed on startup.
    let open_question = meridian_core::ids::RuntimeRequestId::new();
    let sending_question = meridian_core::ids::RuntimeRequestId::new();
    for request_id in [&open_question, &sending_question] {
        seed(OrchestrationCommand::ProviderPermissionRequest {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: first.clone(),
            request_id: request_id.clone(),
            parent_item_id: None,
            kind: meridian_core::domain::ProviderRequestKind::UserInput,
            prompt: "Agent needs your input".into(),
            payload: Some(serde_json::json!({"intro":null,"questions":[{
                "id":"q","header":null,"prompt":"Which environment?","options":[],
                "multiple":false,"required":true,"secret":true,"text":"instead"
            }]})),
        })
        .await;
    }
    seed(OrchestrationCommand::UserInputResolve {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        request_id: sending_question.clone(),
        answers: Some(
            [(
                "q".into(),
                Answer {
                    text: Some(AnswerText("Staging only".into())),
                    choices: vec![],
                },
            )]
            .into_iter()
            .collect(),
        ),
    })
    .await;
    drop(store);

    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ReplayProvider::default()));
    let recovered = Runtime::new(Store::open(&path).await.unwrap(), providers)
        .await
        .unwrap();
    let mut events = recovered.subscribe_events();
    let competitor = Runtime::new(
        Store::open(&path).await.unwrap(),
        ProviderRegistry::default(),
    )
    .await;
    assert!(matches!(
        competitor,
        Err(meridian_server::RuntimeError::Store(
            meridian_store::StoreError::RuntimeAlreadyRunning
        ))
    ));
    if recovered.load_thread(thread_id.clone()).await.unwrap().runs[0].status
        != RunStatus::Interrupted
    {
        wait_for_run_status(&mut events, &first, RunStatus::Interrupted).await;
    }
    let state = recovered.load_thread(thread_id.clone()).await.unwrap();
    for (id, expected) in [
        (open_question, InputStatus::Closed),
        (sending_question, InputStatus::Unconfirmed),
    ] {
        let request = state
            .runtime_requests
            .iter()
            .find(|request| request.id == id)
            .unwrap();
        assert_eq!(request.input_status, Some(expected));
        assert!(request.resolved_at.is_some());
        assert!(
            recovered
                .resolve_user_input(thread_id.clone(), id, None)
                .await
                .is_err()
        );
    }
    assert!(
        !serde_json::to_string(&recovered.events_after(0, 200).await.unwrap())
            .unwrap()
            .contains("Staging only")
    );
    assert!(state.thread.unwrap().queue_paused);
    assert_eq!(state.runs[1].status, RunStatus::Queued);
    assert_eq!(
        state
            .runs
            .iter()
            .find(|run| run.id == steering_run)
            .unwrap()
            .status,
        RunStatus::Failed
    );
    assert!(
        state
            .messages
            .iter()
            .any(|message| message.id == uncertain_message
                && message.status == meridian_core::domain::MessageStatus::Failed)
    );
    assert!(
        state
            .messages
            .iter()
            .all(|message| message.role == MessageRole::User)
    );

    let duplicate = recovered
        .dispatch_message_with_attachments(queued.clone(), None, vec![attachment()])
        .await
        .unwrap();
    assert!(duplicate.duplicate);
    assert_eq!(
        (duplicate.first_sequence, duplicate.last_sequence),
        (receipt.first_sequence, receipt.last_sequence)
    );
    let conflict = recovered
        .dispatch_message_with_attachments(
            DispatchMessageInput {
                text: "changed payload".into(),
                ..queued.clone()
            },
            None,
            vec![attachment()],
        )
        .await;
    assert!(matches!(
        conflict,
        Err(meridian_server::RuntimeError::Store(
            meridian_store::StoreError::MessageIdConflict
        ))
    ));
    let simultaneous = DispatchMessageInput {
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: "same client retry".into(),
    };
    let (left, right) = tokio::join!(
        recovered.dispatch_message(simultaneous.clone()),
        recovered.dispatch_message(simultaneous.clone())
    );
    let (left, right) = (left.unwrap(), right.unwrap());
    assert_ne!(left.duplicate, right.duplicate);
    assert_eq!(left.first_sequence, right.first_sequence);
    let state = recovered.load_thread(thread_id.clone()).await.unwrap();
    assert_eq!(
        state
            .runs
            .iter()
            .filter(|run| run.trigger_message_id.as_ref() == Some(&simultaneous.message_id))
            .count(),
        1
    );
    let duplicate_run = state.runs.last().unwrap().id.clone();
    recovered
        .cancel_queued_run(thread_id.clone(), duplicate_run)
        .await
        .unwrap();
    recovered.resume_queue(thread_id.clone()).await.unwrap();
    wait_for_run_status(&mut events, &second, RunStatus::Completed).await;
    let copies = std::fs::read_dir(data.path().join("state.sqlite.attachments"))
        .unwrap()
        .map(|entry| std::fs::read(entry.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(copies, [file.to_vec()]);
    let state = recovered.load_thread(thread_id).await.unwrap();
    assert_eq!(state.runs.len(), 4);
    let answers = state
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Assistant)
        .collect::<Vec<_>>();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].run_id.as_ref(), Some(&second));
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

struct PermissionProbeProvider;

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for PermissionProbeProvider {
    fn instance_id(&self) -> &str {
        "permission-probe"
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        let thread_id = request.thread.id.clone();
        let run_id = request.run.id.clone();
        events
            .send(meridian_provider::ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        let request_id = meridian_core::ids::RuntimeRequestId::new();
        events
            .send(meridian_provider::ProviderEvent::PermissionRequested {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                request_id: request_id.clone(),
                parent_item_id: None,
                kind: meridian_core::domain::ProviderRequestKind::Permission,
                prompt: "Run the test command?".to_owned(),
                payload: None,
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        let decision = request
            .permission_handler
            .request_permission(meridian_provider::PermissionRequest {
                request_id,
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                kind: meridian_core::domain::ProviderRequestKind::Permission,
                prompt: "Run the test command?".to_owned(),
                payload: None,
            })
            .await?;
        assert_eq!(decision, meridian_core::domain::PermissionDecision::Accept);
        events
            .send(meridian_provider::ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: meridian_core::orchestration::TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        Ok(())
    }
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

    let (request_id, run_id) = timeout(Duration::from_secs(5), async {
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

/// Replay provider that reports which threads it was asked to close.
struct ClosingProvider {
    inner: ReplayProvider,
    closed: tokio::sync::mpsc::UnboundedSender<ThreadId>,
}

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for ClosingProvider {
    fn instance_id(&self) -> &str {
        self.inner.instance_id()
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        self.inner.start_turn(request, events).await
    }

    async fn close_thread(
        &self,
        thread_id: ThreadId,
    ) -> Result<(), meridian_provider::ProviderError> {
        let _ = self.closed.send(thread_id);
        Ok(())
    }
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
    let released = timeout(Duration::from_secs(5), closed.recv())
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

struct FileWritingProvider(&'static str);

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for FileWritingProvider {
    fn instance_id(&self) -> &str {
        self.0
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        let thread_id = request.thread.id.clone();
        let run_id = request.run.id.clone();
        events
            .send(meridian_provider::ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        let path = std::path::Path::new(&request.workspace_root).join("nested-repo/src/lib.rs");
        std::fs::create_dir_all(path.parent().unwrap())
            .map_err(|error| meridian_provider::ProviderError::Runtime(error.to_string()))?;
        std::fs::write(&path, &request.prompt.text)
            .map_err(|error| meridian_provider::ProviderError::Runtime(error.to_string()))?;
        events
            .send(meridian_provider::ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: meridian_core::orchestration::TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        Ok(())
    }
}

#[tokio::test]
async fn completed_turn_captures_a_durable_git_checkpoint_end_to_end() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join(".gitignore"), "target/\n").unwrap();
    let nested = workspace.join("nested-repo");
    std::fs::create_dir_all(&nested).unwrap();
    let init = std::process::Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_LITERAL_PATHSPECS")
        .arg("init")
        .arg("-q")
        .arg(&nested)
        .status()
        .unwrap();
    assert!(init.success());
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(FileWritingProvider("file-writing")));
    let runtime = Runtime::with_workspace(store, providers, temp.path().to_owned(), true)
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();

    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Checkpoint test".to_owned(),
            workspace_root: workspace.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Checkpoint turn".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "file-writing".to_owned(),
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
                text: "pub fn generated() -> u32 { 42 }\n".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();

    timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Ok(batch)
                    if batch.iter().any(|stored| {
                        matches!(
                            &stored.event.kind,
                            DomainEventKind::CheckpointUpdated { checkpoint }
                                if checkpoint.thread_id == thread_id
                        )
                    }) =>
                {
                    return;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("event stream closed"),
            }
        }
    })
    .await
    .expect("timed out waiting for checkpoint");

    let state = runtime.load_thread(thread_id).await.unwrap();
    assert_eq!(state.checkpoints.len(), 1);
    let checkpoint = &state.checkpoints[0];
    assert_eq!(
        checkpoint.status,
        meridian_core::domain::CheckpointStatus::Completed
    );
    assert!(checkpoint.commit_id.is_some());
    assert!(checkpoint.parent_commit_id.is_some());
    assert!(
        !checkpoint
            .files
            .iter()
            .any(|file| file.path == ".gitignore")
    );
    assert!(
        checkpoint
            .files
            .iter()
            .any(|file| file.path == "nested-repo/src/lib.rs" && file.added_lines == 1)
    );
    assert!(!checkpoint.files.iter().any(|file| file.path == "target/"));
    let diff = checkpoint.diff.as_deref().unwrap_or_default();
    assert!(diff.contains("diff --git"));
    assert!(diff.contains("+pub fn generated() -> u32 { 42 }"));
}

#[tokio::test]
async fn isolated_thread_uses_a_git_worktree_end_to_end() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "test@example.com"],
        vec!["config", "user.name", "Test"],
    ] {
        let status = std::process::Command::new("git")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_LITERAL_PATHSPECS")
            .args(&args)
            .current_dir(&workspace)
            .status()
            .unwrap();
        assert!(status.success());
    }
    std::fs::write(workspace.join("base.txt"), "base").unwrap();
    for args in [vec!["add", "base.txt"], vec!["commit", "-qm", "base"]] {
        let status = std::process::Command::new("git")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_LITERAL_PATHSPECS")
            .args(&args)
            .current_dir(&workspace)
            .status()
            .unwrap();
        assert!(status.success());
    }

    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(FileWritingProvider("file-writing")));
    providers.register(Arc::new(FileWritingProvider("other-agent")));
    let runtime = Runtime::with_workspace(store, providers, temp.path().to_owned(), false)
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Worktree test".to_owned(),
            workspace_root: workspace.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Isolated turn".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "file-writing".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: true,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "write the file".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();

    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    wait_for_run_status(&mut events, &state.runs[0].id, RunStatus::Completed).await;
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    let thread = state.thread.unwrap();
    let worktree = thread.worktree_path.expect("worktree path missing");
    let file = "nested-repo/src/lib.rs";
    let path = std::path::Path::new(&worktree).join(file);
    assert_eq!(thread.branch, Some(format!("meridian/{thread_id}")));
    assert!(!workspace.join(file).exists());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "write the file");
    assert!(std::path::Path::new(&worktree).starts_with(temp.path()));
    assert!(state.checkpoints.is_empty());
    assert!(!temp.path().join("checkpoints").exists());

    runtime
        .update_thread(UpdateThreadInput {
            thread_id: thread_id.clone(),
            title: None,
            model_selection: Some(ModelSelection {
                provider_instance_id: "other-agent".to_owned(),
                ..thread.model_selection
            }),
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: Some(false),
        })
        .await
        .unwrap();
    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "write it again".to_owned(),
        })
        .await
        .unwrap();
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    wait_for_run_status(&mut events, &state.runs[1].id, RunStatus::Completed).await;
    let thread = runtime
        .load_thread(thread_id)
        .await
        .unwrap()
        .thread
        .unwrap();
    assert!(thread.worktree_isolation);
    assert_eq!(thread.worktree_path, Some(worktree));
    assert_eq!(thread.model_selection.provider_instance_id, "other-agent");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "write it again");
    assert!(!workspace.join(file).exists());
}

#[tokio::test]
async fn isolated_turn_in_a_non_git_folder_fails_without_launching_the_provider() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("plain-folder");
    std::fs::create_dir(&workspace).unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(FileWritingProvider("file-writing")));
    let store = Store::open_in_memory().await.unwrap();
    let runtime = Runtime::with_workspace(store, providers, temp.path().to_owned(), false)
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Plain folder".to_owned(),
            workspace_root: workspace.to_str().unwrap().to_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Isolated turn".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "file-writing".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: true,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "write the file".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    wait_for_run_status(&mut events, &state.runs[0].id, RunStatus::Failed).await;
    let state = runtime.load_thread(thread_id).await.unwrap();
    assert!(state.thread.unwrap().worktree_path.is_none());
    let run = &state.runs[0];
    assert!(run.started_at.is_none());
    assert!(run.error.as_deref().unwrap().contains("worktree error"));
    assert!(!workspace.join("nested-repo").exists());
}

/// Reports context use twice, then finishes, as Codex and ACP agents do
/// after each model call.
struct UsageProvider;

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for UsageProvider {
    fn instance_id(&self) -> &str {
        "replay"
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        use meridian_provider::ProviderEvent;
        let thread_id = request.thread.id.clone();
        let run_id = request.run.id.clone();
        let usage = |used| ProviderEvent::ContextUsage {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            usage: ContextUsage::new(used, Some(250_000)),
        };
        for event in [
            ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            },
            usage(40_000),
            usage(106_000),
            ProviderEvent::TurnFinished {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                status: meridian_core::orchestration::TerminalRunStatus::Completed,
                error: None,
            },
        ] {
            events
                .send(event)
                .await
                .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        }
        Ok(())
    }
}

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
    let reports = timeout(Duration::from_secs(5), async {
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
    // Reports that queue up behind a commit collapse to the newest one.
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

fn git(cwd: &std::path::Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_LITERAL_PATHSPECS")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn finished_thread(
    runtime: &Runtime,
    events: &mut broadcast::Receiver<Vec<StoredEvent>>,
    project_id: &ProjectId,
    provider: &str,
    worktree_isolation: bool,
) -> ThreadId {
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id: project_id.clone(),
            title: "Short-lived".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: provider.to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "work".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    wait_for_run_status(events, &state.runs[0].id, RunStatus::Completed).await;
    thread_id
}

#[tokio::test]
async fn deleting_an_archived_thread_removes_it_for_every_reader() {
    let (runtime, _store) = replay_runtime().await;
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Delete".to_owned(),
            workspace_root: std::env::temp_dir().display().to_string(),
        })
        .await
        .unwrap();
    let thread_id = finished_thread(&runtime, &mut events, &project_id, "replay", false).await;

    let refused = runtime.delete_thread(thread_id.clone()).await.unwrap_err();
    assert!(
        refused.to_string().contains("archive the thread"),
        "{refused}"
    );
    runtime
        .set_thread_archived(thread_id.clone(), true)
        .await
        .unwrap();
    runtime.delete_thread(thread_id.clone()).await.unwrap();

    timeout(Duration::from_secs(5), async {
        loop {
            let batch = events.recv().await.unwrap();
            if batch.iter().any(|stored| {
                stored.event.thread_id == thread_id
                    && stored.event.kind == DomainEventKind::ThreadDeleted
            }) {
                return;
            }
        }
    })
    .await
    .expect("deletion was not broadcast");
    assert!(runtime.list_threads().await.unwrap().is_empty());
    assert_eq!(
        runtime.load_thread(thread_id.clone()).await.unwrap(),
        Default::default()
    );
    let send = runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "anyone there?".to_owned(),
        })
        .await;
    assert!(send.unwrap_err().to_string().contains("does not exist"));
    let again = runtime.delete_thread(thread_id).await.unwrap_err();
    assert!(again.to_string().contains("does not exist"), "{again}");
}

#[tokio::test]
async fn retention_deletes_expired_archives_but_keeps_worktrees_with_unsaved_work() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    git(&workspace, &["init", "-q"]);
    git(&workspace, &["config", "user.email", "test@example.com"]);
    git(&workspace, &["config", "user.name", "Test"]);
    std::fs::write(workspace.join("base.txt"), "base").unwrap();
    git(&workspace, &["add", "base.txt"]);
    git(&workspace, &["commit", "-qm", "base"]);
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(FileWritingProvider("file-writing")));
    let runtime = Runtime::with_workspace(store, providers, temp.path().join("data"), false)
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Retention".to_owned(),
            workspace_root: workspace.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    // The provider leaves an untracked file in the isolated thread's worktree.
    let unsaved = finished_thread(&runtime, &mut events, &project_id, "file-writing", true).await;
    let plain = finished_thread(&runtime, &mut events, &project_id, "file-writing", false).await;
    let open = finished_thread(&runtime, &mut events, &project_id, "file-writing", false).await;
    for thread_id in [&unsaved, &plain] {
        runtime
            .set_thread_archived(thread_id.clone(), true)
            .await
            .unwrap();
    }

    let now = chrono::Utc::now();
    assert_eq!(runtime.delete_expired_archives(now).await.unwrap(), 0);
    let expired = now + meridian_core::domain::Thread::ARCHIVE_RETENTION;
    assert_eq!(runtime.delete_expired_archives(expired).await.unwrap(), 1);
    let ids = || async {
        let mut ids = runtime
            .list_threads()
            .await
            .unwrap()
            .into_iter()
            .map(|thread| thread.id)
            .collect::<Vec<_>>();
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        ids
    };
    let mut expected = vec![unsaved.clone(), open.clone()];
    expected.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    assert_eq!(
        ids().await,
        expected,
        "the unsaved worktree keeps its thread"
    );

    let worktree = runtime
        .load_thread(unsaved.clone())
        .await
        .unwrap()
        .thread
        .unwrap()
        .worktree_path
        .unwrap();
    let worktree = std::path::Path::new(&worktree);
    git(worktree, &["add", "-A"]);
    git(worktree, &["commit", "-qm", "keep the agent's work"]);
    assert_eq!(runtime.delete_expired_archives(expired).await.unwrap(), 1);
    assert_eq!(ids().await, vec![open]);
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

#[tokio::test]
async fn a_runtime_opened_after_the_last_handle_drops_waits_for_in_flight_effects() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state.sqlite");
    let provider = Arc::new(HeldTurnProvider::new());
    let mut providers = ProviderRegistry::default();
    providers.register(provider.clone());
    let runtime = Runtime::new(Store::open(&path).await.unwrap(), providers)
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let (thread_id, run_id) = create_title_probe_thread(&runtime, "hold the turn").await;
    wait_for_run_status(&mut events, &run_id, RunStatus::Running).await;

    // The turn's effect is still running and keeps the database locked.
    drop(runtime);
    let mut reopened = Box::pin(Runtime::new(
        Store::open(&path).await.unwrap(),
        ProviderRegistry::default(),
    ));
    let waiting =
        std::future::poll_fn(|cx| std::task::Poll::Ready(reopened.as_mut().poll(cx).is_pending()))
            .await;
    assert!(
        waiting,
        "the new runtime must wait, not fail or start early"
    );

    // It takes over as soon as the effect settles.
    provider.release.notify_one();
    let reopened = timeout(Duration::from_secs(5), reopened)
        .await
        .expect("timed out waiting for the lock handover")
        .unwrap();
    let state = reopened.load_thread(thread_id).await.unwrap();
    assert_eq!(state.runs[0].status, RunStatus::Completed);
}
