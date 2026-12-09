use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{
    AssistantStreamTiming, InteractionMode, Message, MessageRole, ModelSelection, RunStatus,
    RuntimeMode, ThreadState, TurnItemKind,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_core::user_input::{
    Answer, AnswerText, Answers, InputStatus, Question, QuestionForm, QuestionOption, TextAnswer,
};
use meridian_provider::{
    ModelOption, ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError,
    ProviderEvent, ProviderRegistry, ProviderTurnRequest, ReplayProvider, SteerDelivery,
};
use meridian_server::transport::{TransportConfig, TransportHandle, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::{ClientCommand, UiClient};
use meridian_ui::model::{AppModel, ConnectionState, ModelCatalog, ThreadStatus};
use meridian_ui::shell::Shell;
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

struct GatedProvider {
    finish_reply: Mutex<Option<oneshot::Receiver<()>>>,
    discovery: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

#[async_trait::async_trait]
impl ProviderDriver for GatedProvider {
    fn instance_id(&self) -> &str {
        "replay"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ReplayProvider::default().descriptor()
    }

    async fn list_models(&self, cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        ReplayProvider::default().list_models(cwd).await
    }

    async fn models_for_selection(
        &self,
        cwd: &str,
        _model: &str,
    ) -> Result<Vec<ModelOption>, ProviderError> {
        let (started, finish) = self.discovery.lock().unwrap().take().unwrap();
        started.send(()).unwrap();
        finish
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        self.list_models(cwd).await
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
            stream_timing: Some(AssistantStreamTiming {
                first_chunk_bytes: "First chunk".len(),
                streamed_bytes: "First chunk".len(),
                elapsed_ms: 0,
            }),
        })
        .await?;
        let gate = self.finish_reply.lock().unwrap().take().unwrap();
        gate.await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        send(ProviderEvent::AssistantDelta {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            message_id,
            text: ", final chunk".to_owned(),
            stream_timing: Some(AssistantStreamTiming {
                first_chunk_bytes: "First chunk".len(),
                streamed_bytes: "First chunk, final chunk".len(),
                elapsed_ms: 500,
            }),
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

    async fn answer_isolated_prompt(
        &self,
        request: meridian_provider::IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        ReplayProvider::default()
            .answer_isolated_prompt(request)
            .await
    }
}

#[test]
fn native_ui_streams_while_model_discovery_and_turn_completion_are_blocked() {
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
    let (discovery_started, started) = oneshot::channel();
    let (finish_discovery, discovery_gate) = oneshot::channel();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let (orchestration, server) = runtime.block_on(async {
        let store = Store::open_in_memory().await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(GatedProvider {
            finish_reply: Mutex::new(Some(gate)),
            discovery: Mutex::new(Some((discovery_started, discovery_gate))),
        }));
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
    harness.send([ClientCommand::CreateThread(
        Box::new(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id: harness.model.selected_project.clone().unwrap(),
            title: meridian_core::title::derive_title("hello from the native client"),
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
            initial_message: Some(meridian_core::orchestration::MessageInput {
                message_id: MessageId::new(),
                text: "hello from the native client".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        }),
        vec![],
    )]);
    let load = harness.model.select_thread(thread_id.clone());
    harness.send(load);
    harness.wait_until("thread", |model| {
        model
            .thread
            .as_ref()
            .is_some_and(|state| state.thread.is_some())
            && model.threads.iter().any(|thread| thread.id == thread_id)
    });

    let discovery =
        harness
            .model
            .ensure_model_catalog("replay", Some("replay-small".to_owned()), None);
    harness.send(discovery);
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), started)
            .await
            .unwrap()
            .unwrap()
    });

    let sent = Instant::now();
    harness.wait_until(
        "first chunk and title while the provider is blocked",
        |model| {
            model.thread.as_ref().and_then(final_reply) == Some("First chunk")
                && model
                    .thread
                    .as_ref()
                    .is_some_and(|state| state.active_run().is_some())
                && model
                    .threads
                    .iter()
                    .any(|thread| thread.title == "Replay: hello from the native client")
                && model
                    .thread
                    .as_ref()
                    .and_then(|state| state.thread.as_ref())
                    .is_some_and(|thread| thread.title == "Replay: hello from the native client")
        },
    );
    eprintln!("native client saw the first chunk in {:?}", sent.elapsed());
    assert!(!data.path().join("checkpoints").exists());
    assert_eq!(
        harness
            .model
            .selected_model_options("replay", "replay-small"),
        Some(&ModelCatalog::Loading)
    );
    release.send(()).unwrap();

    harness.wait_until("reply", |model| {
        model.thread.as_ref().and_then(final_reply) == Some("First chunk, final chunk")
            && model.thread_status(&thread_id) == ThreadStatus::Idle
            && model
                .thread
                .as_ref()
                .is_some_and(|state| state.runs.iter().all(|run| run.status.is_terminal()))
    });

    finish_discovery.send(()).unwrap();
    harness.wait_until("selected model options", |model| {
        matches!(
            model.selected_model_options("replay", "replay-small"),
            Some(ModelCatalog::Ready(_))
        )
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
    let reply = server_state
        .turn_items
        .iter()
        .find(|item| item.kind == TurnItemKind::AssistantMessage)
        .unwrap();
    assert_eq!(
        reply.assistant_stream_timing(),
        Some(AssistantStreamTiming {
            first_chunk_bytes: "First chunk".len(),
            streamed_bytes: "First chunk, final chunk".len(),
            elapsed_ms: 500,
        }),
    );
    drop(harness);
    runtime.block_on(server.shutdown()).unwrap();
}

enum ReplyStep {
    Text(&'static str),
    Tool(&'static str, serde_json::Value),
    Steered(String),
    Usage(u64, Option<u64>),
    Finish,
    Interrupt,
    Fail,
}

struct ControlledReply {
    thread_id: ThreadId,
    run_id: RunId,
    prompt: String,
    attachments: Vec<meridian_provider::ProviderAttachment>,
    steps: mpsc::UnboundedSender<ReplyStep>,
}

struct NavigationProvider {
    replies: mpsc::UnboundedSender<ControlledReply>,
    active: Mutex<std::collections::HashMap<ThreadId, ControlledReply>>,
}

#[async_trait::async_trait]
impl ProviderDriver for NavigationProvider {
    fn instance_id(&self) -> &str {
        "navigation-test"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: self.instance_id().to_owned(),
            display_name: "Test provider".into(),
            driver: "test".into(),
            capabilities: ProviderCapabilities {
                steer: true,
                ..Default::default()
            },
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let thread_id = request.thread.id;
        let run_id = request.run.id;
        let message_id = MessageId::new();
        let (steps, mut receiver) = mpsc::unbounded_channel();
        let reply = || ControlledReply {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            prompt: request.prompt.text.clone(),
            attachments: request.attachments.clone(),
            steps: steps.clone(),
        };
        self.active
            .lock()
            .unwrap()
            .insert(thread_id.clone(), reply());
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
        self.replies
            .send(reply())
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        let status = loop {
            let text = match receiver.recv().await {
                Some(ReplyStep::Text(text)) => text.to_owned(),
                Some(ReplyStep::Tool(title, payload)) => {
                    send(ProviderEvent::TurnItemUpdate {
                        thread_id: thread_id.clone(),
                        run_id: run_id.clone(),
                        item_id: meridian_core::ids::TurnItemId::new(),
                        kind: TurnItemKind::ToolCall,
                        status: meridian_core::domain::TurnItemStatus::Completed,
                        title: Some(title.into()),
                        text: None,
                        payload: Some(payload),
                        append_text: false,
                    })
                    .await?;
                    continue;
                }
                Some(ReplyStep::Steered(text)) => format!(" | steered with {text}"),
                Some(ReplyStep::Usage(used, window)) => {
                    send(ProviderEvent::ContextUsage {
                        thread_id: thread_id.clone(),
                        run_id: run_id.clone(),
                        usage: meridian_core::domain::ContextUsage::new(used, window),
                    })
                    .await?;
                    continue;
                }
                Some(ReplyStep::Finish) => break TerminalRunStatus::Completed,
                Some(ReplyStep::Interrupt) => break TerminalRunStatus::Interrupted,
                Some(ReplyStep::Fail) => break TerminalRunStatus::Failed,
                None => return Err(ProviderError::EventConsumerStopped),
            };
            send(ProviderEvent::AssistantDelta {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                message_id: message_id.clone(),
                text,
                stream_timing: None,
            })
            .await?;
        };
        self.active.lock().unwrap().remove(&thread_id);
        send(ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status,
            error: None,
        })
        .await
    }

    async fn steer_turn(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        message: &Message,
        attachments: &[meridian_provider::ProviderAttachment],
    ) -> Result<SteerDelivery, ProviderError> {
        match message.text.as_str() {
            "Provider rejects this steer" => return Ok(SteerDelivery::Unavailable),
            "Provider loses this acknowledgment" => {
                return Err(ProviderError::Runtime(
                    "Steering delivery could not be confirmed".into(),
                ));
            }
            _ => {}
        }
        let text = if attachments.is_empty() {
            message.text.clone()
        } else {
            let bytes = std::fs::read(&attachments[0].path).unwrap();
            String::from_utf8(bytes).unwrap()
        };
        let active = self.active.lock().unwrap();
        let Some(reply) = active
            .get(thread_id)
            .filter(|reply| reply.run_id == *run_id)
        else {
            return Ok(SteerDelivery::Unavailable);
        };
        reply
            .steps
            .send(ReplyStep::Steered(text))
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        Ok(SteerDelivery::Accepted)
    }

    async fn interrupt_turn(
        &self,
        thread_id: ThreadId,
        run_id: meridian_core::ids::RunId,
    ) -> Result<(), ProviderError> {
        let active = self.active.lock().unwrap();
        let reply = active
            .get(&thread_id)
            .filter(|reply| reply.run_id == run_id)
            .ok_or_else(|| ProviderError::Runtime("wrong run was interrupted".to_owned()))?;
        reply
            .steps
            .send(ReplyStep::Interrupt)
            .map_err(|_| ProviderError::EventConsumerStopped)
    }
}

struct Desktop {
    window: egui_kittest::Harness<'static, Shell>,
    client: UiClient,
}

struct QuestionProvider(mpsc::UnboundedSender<Answers>);

#[async_trait::async_trait]
impl ProviderDriver for QuestionProvider {
    fn instance_id(&self) -> &str {
        "question-test"
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let thread_id = request.thread.id;
        let run_id = request.run.id;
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
        let request_id = RuntimeRequestId::new();
        let response = request.permission_handler.register_user_input(&request_id);
        let form = QuestionForm {
            intro: None,
            questions: vec![
                Question {
                    id: "store".into(),
                    header: Some("Storage".into()),
                    prompt: "Which database?".into(),
                    options: (1..=12)
                        .map(|index| QuestionOption {
                            label: format!("Storage option {index}"),
                            description: Some("An alternative for the workspace".into()),
                        })
                        .chain([QuestionOption {
                            label: "Postgres".into(),
                            description: Some("Shared and relational".into()),
                        }])
                        .collect(),
                    multiple: false,
                    required: true,
                    secret: false,
                    text: TextAnswer::Alongside,
                },
                Question {
                    id: "details".into(),
                    header: None,
                    prompt: "What constraints apply?".into(),
                    options: vec![],
                    multiple: false,
                    required: true,
                    secret: false,
                    text: TextAnswer::Instead,
                },
                Question {
                    id: "custom".into(),
                    header: None,
                    prompt: "How should we deploy?".into(),
                    options: vec![],
                    multiple: false,
                    required: true,
                    secret: true,
                    text: TextAnswer::Instead,
                },
            ],
        };
        send(ProviderEvent::PermissionRequested {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            request_id: request_id.clone(),
            kind: meridian_core::domain::ProviderRequestKind::UserInput,
            prompt: "Agent needs your input".into(),
            payload: Some(serde_json::to_value(form).unwrap()),
        })
        .await?;
        let answer = response
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        let status = if let Some(answers) = answer {
            self.0.send(answers).unwrap();
            InputStatus::Sent
        } else {
            InputStatus::Skipped
        };
        send(ProviderEvent::UserInputClosed {
            thread_id: thread_id.clone(),
            request_id,
            status,
        })
        .await?;
        send(ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        })
        .await
    }
}

fn painted_text_metrics(output: &egui::FullOutput, needle: &str) -> (egui::Pos2, egui::Vec2) {
    output
        .shapes
        .iter()
        .find_map(|clipped| {
            if let egui::epaint::Shape::Text(text) = &clipped.shape
                && text.galley.text() == needle
            {
                Some((text.pos, text.galley.size()))
            } else {
                None
            }
        })
        .unwrap_or_else(|| panic!("missing painted text {needle:?}"))
}

fn painted_text_center_y(output: &egui::FullOutput, needle: &str) -> f32 {
    let (pos, size) = painted_text_metrics(output, needle);
    pos.y + size.y / 2.0
}

fn assert_vertically_centered(
    output: &egui::FullOutput,
    needle: &str,
    bounds: egui::accesskit::Rect,
) {
    let input_center = (bounds.y0 + bounds.y1) / 2.0;
    let text_center = f64::from(painted_text_center_y(output, needle));
    assert!(
        (text_center - input_center).abs() <= 0.51,
        "{needle:?} center {text_center}, input center {input_center}"
    );
}

#[test]
fn desktop_answers_a_pending_form_across_websocket_and_keeps_the_reply_out_of_events() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let (answers, mut observed) = mpsc::unbounded_channel();
    let (runtime, server, thread_id) = rt.block_on(async {
        let mut registry = ProviderRegistry::default();
        registry.register(Arc::new(QuestionProvider(answers)));
        let runtime = Runtime::new(Store::open_in_memory().await.unwrap(), registry)
            .await
            .unwrap();
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Questions project".into(),
                workspace_root: std::env::temp_dir().display().to_string(),
            })
            .await
            .unwrap();
        let thread_id = ThreadId::new();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Question round trip".into(),
                model_selection: ModelSelection {
                    provider_instance_id: "question-test".into(),
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: None,
            })
            .await
            .unwrap();
        let server = serve(
            runtime.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("question-ui-test".into()),
            },
        )
        .await
        .unwrap();
        (runtime, server, thread_id)
    });
    let launch = || Desktop {
        window: egui_kittest::Harness::builder()
            .with_size(egui::vec2(860.0, 560.0))
            .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), Shell::default()),
        client: UiClient::connect(
            format!("http://{}", server.local_addr()),
            "question-ui-test".into(),
            Arc::new(|| {}),
        ),
    };
    let mut desktop = launch();
    desktop.wait("thread list", |model| {
        model.threads.iter().any(|thread| thread.id == thread_id) && !model.projects.is_empty()
    });
    desktop.open("Question round trip", &thread_id);
    desktop.type_message("Ask me before choosing.");
    desktop.click("Send");
    desktop.wait("question", |model| {
        model.thread_status(&thread_id) == ThreadStatus::NeedsInput
    });
    let id = desktop
        .window
        .state()
        .model
        .thread
        .as_ref()
        .unwrap()
        .runtime_requests[0]
        .id
        .clone();
    assert!(observed.try_recv().is_err());
    let invalid = [(
        "unknown".to_owned(),
        Answer {
            choices: vec![99],
            text: None,
        },
    )]
    .into_iter()
    .collect();
    assert!(
        rt.block_on(runtime.resolve_user_input(thread_id.clone(), id.clone(), Some(invalid)))
            .is_err()
    );
    assert!(
        rt.block_on(runtime.resolve_user_input(ThreadId::new(), id.clone(), None))
            .is_err()
    );
    assert!(
        rt.block_on(runtime.resolve_permission(
            thread_id.clone(),
            id.clone(),
            meridian_core::domain::PermissionDecision::Accept
        ))
        .is_err()
    );
    drop(desktop);

    let mut desktop = launch();
    desktop.wait("reconnected thread list", |model| {
        model.threads.iter().any(|thread| thread.id == thread_id) && !model.projects.is_empty()
    });
    desktop.open("Question round trip", &thread_id);
    desktop.window.get_by_label("Agent question");
    desktop.window.get_by_label("1 of 3");
    assert!(
        desktop
            .window
            .query_by_label("Agent asked for input")
            .is_none()
    );
    let next = desktop.window.get_by_label("Next");
    assert!(next.accesskit_node().is_disabled());
    let next_bounds = next.accesskit_node().bounding_box().unwrap();
    let first = desktop.window.get_by_label("Storage option 1");
    first.hover();
    desktop.window.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -1200.0),
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
        phase: egui::TouchPhase::Move,
    });
    desktop.window.run();
    assert_eq!(
        desktop
            .window
            .get_by_label("Next")
            .accesskit_node()
            .bounding_box(),
        Some(next_bounds)
    );
    let row = desktop
        .window
        .get_by_role_and_label(egui::accesskit::Role::RadioButton, "Postgres");
    assert_eq!(
        row.accesskit_node().description().as_deref(),
        Some("Shared and relational")
    );
    let row_bounds = row.accesskit_node().bounding_box().unwrap();
    assert!(
        row_bounds.y1 < next_bounds.y0,
        "{row_bounds:?}, {next_bounds:?}"
    );
    let pos = egui::pos2((row_bounds.x1 - 12.0) as f32, (row_bounds.y1 - 8.0) as f32);
    desktop.window.hover_at(pos);
    desktop.window.drag_at(pos);
    desktop.window.drop_at(pos);
    desktop.draw();
    assert!(
        !desktop
            .window
            .get_by_label("Next")
            .accesskit_node()
            .is_disabled()
    );
    let note = desktop.window.get_by_role_and_label(
        egui::accesskit::Role::MultilineTextInput,
        "Custom answer or note",
    );
    let note_bounds = note.accesskit_node().bounding_box().unwrap();
    assert_eq!(note_bounds.y1 - note_bounds.y0, 38.0);
    note.click();
    note.type_text("Use the existing replica");
    desktop.draw();
    assert_vertically_centered(
        desktop.window.output(),
        "Use the existing replica",
        note_bounds,
    );
    desktop.click("Next");
    desktop.window.get_by_label("2 of 3");
    desktop.window.get_by_label("What constraints apply?");
    desktop.click("Back");
    desktop.click("Next");
    let written = desktop.window.get_by_role_and_label(
        egui::accesskit::Role::MultilineTextInput,
        "Write your answer",
    );
    let written_bounds = written.accesskit_node().bounding_box().unwrap();
    assert_eq!(written_bounds.y1 - written_bounds.y0, 58.0);
    written.click();
    written.type_text("Canary in staging");
    desktop.draw();
    let (written_pos, _) = painted_text_metrics(desktop.window.output(), "Canary in staging");
    assert!(
        (f64::from(written_pos.x) - written_bounds.x0).abs() <= 0.01
            && (f64::from(written_pos.y) - written_bounds.y0).abs() <= 0.01,
        "written text starts at {written_pos:?}, input bounds {written_bounds:?}"
    );
    desktop.click("Next");
    desktop.window.get_by_label("3 of 3");
    desktop.window.get_by_label("How should we deploy?");
    desktop.click("Back");
    desktop.click("Next");
    let input = desktop
        .window
        .get_by_role_and_label(egui::accesskit::Role::PasswordInput, "Private answer");
    let input_bounds = input.accesskit_node().bounding_box().unwrap();
    assert_eq!(input_bounds.y1 - input_bounds.y0, 38.0);
    let footer_bounds = desktop
        .window
        .get_by_label("Send answers")
        .accesskit_node()
        .bounding_box()
        .unwrap();
    assert!(
        input_bounds.y1 < footer_bounds.y0,
        "{input_bounds:?} overlaps {footer_bounds:?}"
    );
    input.click();
    input.type_text("Deploy token canary");
    desktop.draw();
    let masked: String = std::iter::repeat_n(
        egui::epaint::text::PASSWORD_REPLACEMENT_CHAR,
        "Deploy token canary".chars().count(),
    )
    .collect();
    assert_vertically_centered(desktop.window.output(), &masked, input_bounds);
    let submit = desktop.window.get_by_label("Send answers");
    assert!(!submit.accesskit_node().is_disabled());
    let rect = submit.accesskit_node().bounding_box().unwrap();
    assert!(
        rect.x0 > 268.0 && rect.x1 < 860.0 && rect.y1 < 560.0,
        "{rect:?}"
    );
    submit.click();
    desktop.draw();
    let received = rt
        .block_on(async { tokio::time::timeout(Duration::from_secs(5), observed.recv()).await })
        .unwrap()
        .unwrap();
    assert_eq!(received["store"].choices, vec![12]);
    assert_eq!(
        received["store"].text,
        Some(AnswerText("Use the existing replica".into()))
    );
    assert_eq!(
        received["details"].text,
        Some(AnswerText("Canary in staging".into()))
    );
    assert_eq!(
        received["custom"].text,
        Some(AnswerText("Deploy token canary".into()))
    );
    desktop.wait("question sent", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state.runtime_requests[0].input_status == Some(InputStatus::Sent)
                && state.active_run().is_none()
        })
    });
    desktop.window.get_by_label("Answers sent");
    assert!(
        rt.block_on(runtime.resolve_user_input(thread_id, id, None))
            .is_err()
    );
    let events = rt.block_on(runtime.events_after(0, 200)).unwrap();
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Deploy token canary")
    );
    drop(desktop);
    rt.block_on(server.shutdown()).unwrap();
}

impl Desktop {
    fn draw(&mut self) {
        self.window.run_steps(3);
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    fn wait(&mut self, reason: &str, until: impl Fn(&AppModel) -> bool) {
        self.wait_until(reason, |desktop| until(&desktop.window.state().model));
    }

    /// Applies client updates until the drawn window satisfies `until`.
    fn wait_until(&mut self, reason: &str, until: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !until(self) {
            let update = self
                .client
                .updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out waiting for {reason}; errors: {:?}; statuses: {:?}",
                        self.window.state().model.errors,
                        self.window.state().model.thread.as_ref().map(|state| state
                            .runs
                            .iter()
                            .map(|run| run.status)
                            .collect::<Vec<_>>())
                    )
                });
            self.window.state_mut().apply(update);
            self.draw();
        }
    }

    fn open(&mut self, title: &str, thread: &ThreadId) {
        self.window
            .get_by_role_and_label(egui::accesskit::Role::Button, title)
            .click();
        self.draw();
        self.wait(title, |model| {
            model
                .thread
                .as_ref()
                .and_then(|state| state.thread.as_ref())
                .is_some_and(|loaded| &loaded.id == thread)
        });
    }

    fn type_message(&mut self, text: &str) {
        let editor = self
            .window
            .get_by_role(egui::accesskit::Role::MultilineTextInput);
        editor.click();
        editor.type_text(text);
        self.draw();
    }

    fn click(&mut self, label: &str) {
        self.window
            .get_by_role_and_label(egui::accesskit::Role::Button, label)
            .click();
        self.draw();
    }

    /// Clicks a button and draws only the frame that handles the click.
    fn click_once(&mut self, label: &str) {
        self.window
            .get_by_role_and_label(egui::accesskit::Role::Button, label)
            .click();
        self.frame();
    }

    /// Draws exactly one display frame and sends what it asked for.
    fn frame(&mut self) {
        self.window.step();
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    /// The next update from the server, within a bounded deadline.
    fn next_update(&mut self, reason: &str) -> meridian_ui::client::ClientUpdate {
        self.client
            .updates
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("timed out waiting for {reason}"))
    }

    fn wait_for_text(&mut self, text: &str) {
        self.wait(text, |model| {
            model.thread.as_ref().and_then(final_reply) == Some(text)
        });
        self.window.get_by_label_contains(text);
    }
}

#[test]
fn projects_form_preserves_the_path_and_opens_the_saved_project() {
    use egui::accesskit::Role;
    use std::cell::Cell;

    let data = tempfile::tempdir().unwrap();
    let folder = data.path().join("Design workspace");
    std::fs::create_dir(&folder).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (orchestration, server) = runtime.block_on(async {
        let store = Store::open(data.path().join("state.sqlite")).await.unwrap();
        let orchestration = Runtime::with_workspace(
            store,
            ProviderRegistry::default(),
            data.path().into(),
            false,
        )
        .await
        .unwrap();
        let server = serve(
            orchestration.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: None,
            },
        )
        .await
        .unwrap();
        (orchestration, server)
    });
    let picked_folder = folder.clone();
    let cancelled = Cell::new(false);
    let shell = Shell::default().with_folder_picker(Box::new(move || {
        cancelled.replace(true).then(|| picked_folder.clone())
    }));
    let mut desktop = Desktop {
        window: egui_kittest::Harness::builder()
            .with_size(egui::vec2(860.0, 560.0))
            .build_ui_state(|ui, shell| shell.ui(ui), shell),
        client: UiClient::connect(
            format!("http://{}", server.local_addr()),
            String::new(),
            Arc::new(|| {}),
        ),
    };
    desktop.wait("connection", |model| {
        model.connection == ConnectionState::Connected
    });
    desktop.click("Add your first project");
    let editor = desktop.window.get_by_role(Role::TextInput);
    assert!(editor.accesskit_node().is_focused());
    assert!(
        desktop
            .window
            .get_by_label("Add project")
            .accesskit_node()
            .is_disabled()
    );
    editor.type_text("/draft/workspace");
    desktop.draw();
    desktop.click("Browse…");
    let editor = desktop.window.get_by_role(Role::TextInput).accesskit_node();
    assert_eq!(editor.value().as_deref(), Some("/draft/workspace"));
    assert!(editor.is_focused());

    desktop.window.key_press(egui::Key::Escape);
    desktop.draw();
    assert!(desktop.window.query_by_role(Role::TextInput).is_none());
    assert!(
        desktop
            .window
            .get_by_label("Add")
            .accesskit_node()
            .is_focused()
    );
    desktop.click("Add");
    desktop.click("Browse…");
    assert_eq!(
        desktop
            .window
            .get_by_role(Role::TextInput)
            .accesskit_node()
            .value()
            .as_deref(),
        folder.to_str()
    );
    assert!(
        runtime
            .block_on(orchestration.list_projects())
            .unwrap()
            .is_empty()
    );

    desktop.window.key_press(egui::Key::Enter);
    desktop.draw();
    desktop.window.get_by_label("Adding project…");
    desktop.wait("saved project", |model| model.selected_project().is_some());
    assert!(desktop.window.query_by_role(Role::TextInput).is_none());
    let projects = runtime.block_on(orchestration.list_projects()).unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].title, "Design workspace");
    assert_eq!(Some(projects[0].workspace_root.as_str()), folder.to_str());
    assert_eq!(
        desktop.window.state().model.selected_project.as_ref(),
        Some(&projects[0].id)
    );
}

struct LiveDesktop {
    _data: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
    orchestration: Runtime,
    server: TransportHandle,
    replies: mpsc::UnboundedReceiver<ControlledReply>,
    desktop: Desktop,
    alpha: ThreadId,
    beta: ThreadId,
}

fn live_desktop() -> LiveDesktop {
    live_desktop_with_shell(Shell::default(), |_| {})
}

fn live_desktop_with_shell(
    shell: Shell,
    setup: impl FnOnce(&egui::Context) + 'static,
) -> LiveDesktop {
    let data = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (started, replies) = mpsc::unbounded_channel();
    let alpha = ThreadId::new();
    let beta = ThreadId::new();
    let (orchestration, server) = runtime.block_on(async {
        let store = Store::open(data.path().join("state.sqlite")).await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(NavigationProvider {
            replies: started,
            active: Mutex::default(),
        }));
        let orchestration =
            Runtime::with_workspace(store, providers, data.path().to_owned(), false)
                .await
                .unwrap();
        let project_id = ProjectId::new();
        orchestration
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Navigation test".to_owned(),
                workspace_root: data.path().display().to_string(),
            })
            .await
            .unwrap();
        for (thread_id, title) in [(&alpha, "Alpha thread"), (&beta, "Beta thread")] {
            orchestration
                .create_thread(CreateThreadInput {
                    thread_id: thread_id.clone(),
                    project_id: project_id.clone(),
                    title: title.to_owned(),
                    model_selection: ModelSelection {
                        provider_instance_id: "navigation-test".to_owned(),
                        model: None,
                        options: Default::default(),
                    },
                    runtime_mode: RuntimeMode::Auto,
                    interaction_mode: InteractionMode::Default,
                    branch: None,
                    worktree_path: None,
                    worktree_isolation: false,
                    initial_message: None,
                })
                .await
                .unwrap();
        }
        let server = serve(
            orchestration.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("navigation-test-token".to_owned()),
            },
        )
        .await
        .unwrap();
        (orchestration, server)
    });
    let url = format!("http://{}", server.local_addr());
    let token = "navigation-test-token";
    let shell = shell.with_attachment_server(&url, token.to_owned());
    let mut desktop = Desktop {
        window: egui_kittest::Harness::builder()
            .with_size(egui::vec2(860.0, 560.0))
            .with_context_setup(setup)
            .build_ui_state(|ui, shell| shell.ui(ui), shell),
        client: UiClient::connect(url, token.to_owned(), Arc::new(|| {})),
    };
    desktop.wait("both sidebar rows", |model| {
        model.projects.len() == 1 && model.threads.len() == 2
    });
    LiveDesktop {
        _data: data,
        runtime,
        orchestration,
        server,
        replies,
        desktop,
        alpha,
        beta,
    }
}

fn next_run(
    runtime: &tokio::runtime::Runtime,
    replies: &mut mpsc::UnboundedReceiver<ControlledReply>,
) -> ControlledReply {
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), replies.recv())
            .await
            .unwrap()
            .unwrap()
    })
}

#[test]
fn composer_footer_shows_the_branch_for_its_working_directory_only() {
    use meridian_ui::client::ClientUpdate;

    let LiveDesktop {
        _data,
        runtime,
        orchestration,
        server,
        mut desktop,
        alpha,
        ..
    } = live_desktop();
    let plain = _data.path().display().to_string();

    let paths = tempfile::tempdir().unwrap();
    let init = |folder, branch| {
        let cwd = paths.path().join(folder);
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q", "-b", branch])
                .arg(&cwd)
                .status()
                .unwrap()
                .success()
        );
        cwd.display().to_string()
    };
    let root = init("project", "footer-project");
    let worktree = init("isolated", "footer-isolated");
    let project_id = ProjectId::new();
    let thread_id = ThreadId::new();
    runtime.block_on(async {
        orchestration
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Git project".into(),
                workspace_root: root.clone(),
            })
            .await
            .unwrap();
        orchestration
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id: project_id.clone(),
                title: "Isolated thread".into(),
                model_selection: ModelSelection {
                    provider_instance_id: "navigation-test".into(),
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: RuntimeMode::Auto,
                interaction_mode: InteractionMode::Default,
                branch: Some("stale-saved-branch".into()),
                worktree_path: Some(worktree.clone()),
                worktree_isolation: true,
                initial_message: None,
            })
            .await
            .unwrap();
    });

    let wait_for_branch = |desktop: &mut Desktop, cwd: &str, expected: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let update = desktop
                .client
                .updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| panic!("timed out waiting for branch for {cwd}"));
            let done = matches!(&update, ClientUpdate::WorkspaceBranch { cwd: path, branch }
                if path == cwd && branch.as_deref() == Some(expected));
            desktop.window.state_mut().apply(update);
            desktop.draw();
            if done {
                break;
            }
        }
    };

    desktop.client.send(ClientCommand::Refresh);
    desktop.wait("Git project and isolated thread", |model| {
        model.project(&project_id).is_some()
            && model.threads.iter().any(|thread| thread.id == thread_id)
    });
    desktop.click("Git project");
    desktop.click("New thread");
    wait_for_branch(&mut desktop, &root, "footer-project");
    desktop.window.get_by_label("footer-project");

    desktop.open("Isolated thread", &thread_id);
    wait_for_branch(&mut desktop, &worktree, "footer-isolated");
    desktop.window.get_by_label(&worktree);
    desktop.window.get_by_label("footer-isolated");
    assert!(desktop.window.query_by_label("footer-project").is_none());
    assert!(
        desktop
            .window
            .query_by_label_contains("stale-saved-branch")
            .is_none()
    );

    desktop.open("Alpha thread", &alpha);
    desktop.window.get_by_label(&plain);
    assert!(desktop.window.query_by_label_contains("footer-").is_none());
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn desktop_attaches_files_to_new_queued_and_steered_messages() {
    use egui::accesskit::Role;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::path::{Path, PathBuf};

    #[derive(Debug)]
    struct FileDrop(PathBuf);

    impl egui::DroppedFile for FileDrop {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            panic!("the desktop must read file drops off the UI thread")
        }
    }

    let source = tempfile::tempdir().unwrap();
    let pdf = source.path().join("Spec – résumé.pdf");
    let remove = source.path().join("remove.txt");
    let rejected = source.path().join("movie.MOV");
    let keyed = source.path().join("keyed.txt");
    let notes = source.path().join("notes.txt");
    let steer = source.path().join("direction.txt");
    let choices = RefCell::new(VecDeque::from([
        vec![pdf.clone(), remove, keyed, rejected, pdf.clone()],
        vec![steer.clone()],
    ]));
    let LiveDesktop {
        _data,
        runtime,
        orchestration,
        server,
        mut replies,
        mut desktop,
        ..
    } = live_desktop_with_shell(
        Shell::default().with_file_picker(Box::new(move || {
            choices.borrow_mut().pop_front().unwrap_or_default()
        })),
        |_| {},
    );
    desktop.click("New thread");
    desktop.click("Attach files");
    desktop
        .window
        .get_by_label("Video attachments are not supported.");
    desktop.click("Remove remove.txt");
    desktop.window.get_by_label("Remove Spec – résumé.pdf");

    // A focused tile removes its file from the keyboard and hands focus back
    // to the message field.
    desktop.window.get_by_label("Preview keyed.txt").focus();
    desktop.draw();
    desktop.window.key_press(egui::Key::Backspace);
    desktop.draw();
    assert!(desktop.window.query_by_label("Preview keyed.txt").is_none());
    desktop.window.get_by_label("Preview Spec – résumé.pdf");
    assert!(
        desktop
            .window
            .get_by_role(Role::MultilineTextInput)
            .accesskit_node()
            .is_focused()
    );

    // The selected file is not available yet. A failed send must not create a
    // thread or remove the file from the draft.
    desktop.click("Send");
    desktop.wait("local read error", |model| {
        model
            .errors
            .iter()
            .any(|error| error.contains("Could not read"))
    });
    desktop.window.get_by_label("Remove Spec – résumé.pdf");
    assert_eq!(
        runtime
            .block_on(orchestration.list_threads())
            .unwrap()
            .len(),
        2
    );

    let contents = b"%PDF-1.4\n% Meridian attachment fixture\n";
    std::fs::write(&pdf, contents).unwrap();
    desktop.click("Send");
    let first = next_run(&runtime, &mut replies);
    let thread_id = first.thread_id.clone();
    assert!(first.prompt.is_empty());
    assert_eq!(first.attachments.len(), 1);
    let file = &first.attachments[0];
    assert_eq!(file.metadata.media_type, "application/pdf");
    assert_ne!(file.path, pdf);
    std::fs::remove_file(&pdf).unwrap();
    assert_eq!(std::fs::read(&file.path).unwrap(), contents);
    desktop.wait("new attachment thread", |model| {
        model.selected_thread.as_ref() == Some(&thread_id)
            && model.thread.as_ref().is_some_and(|state| {
                state
                    .runs
                    .iter()
                    .any(|run| run.status == RunStatus::Running)
            })
    });
    assert!(
        desktop
            .window
            .query_by_label("Remove Spec – résumé.pdf")
            .is_none()
    );

    std::fs::write(&notes, "original notes").unwrap();
    desktop
        .window
        .input_mut()
        .dropped_files
        .push(Arc::new(FileDrop(notes.clone())));
    desktop.draw();
    desktop.window.get_by_label("Remove notes.txt");
    desktop.click("Queue message");
    desktop.wait("attachment queued", |model| {
        model
            .thread
            .as_ref()
            .is_some_and(|state| state.runs.iter().any(|run| run.status == RunStatus::Queued))
    });
    desktop
        .window
        .get_by_label_contains("Cancel queued message “notes.txt”");
    std::fs::write(&notes, "not the uploaded bytes").unwrap();

    std::fs::write(&steer, "Use the red line").unwrap();
    first
        .steps
        .send(ReplyStep::Text("Reading attachments"))
        .unwrap();
    desktop.wait_for_text("Reading attachments");
    desktop.click("Attach files");
    desktop.click("Steer active turn");
    desktop.wait_for_text("Reading attachments | steered with Use the red line");
    desktop.wait("steered attachment acknowledged", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state.messages.iter().any(|message| {
                message.run_id.as_ref() == Some(&first.run_id)
                    && message
                        .attachments
                        .iter()
                        .any(|file| file.name == "direction.txt")
            })
        })
    });
    first.steps.send(ReplyStep::Finish).unwrap();
    let queued = next_run(&runtime, &mut replies);
    assert_eq!(queued.thread_id, thread_id);
    assert_eq!(
        std::fs::read(&queued.attachments[0].path).unwrap(),
        b"original notes"
    );
    queued.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("queue finished", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state.runs.len() == 3
                && state
                    .runs
                    .iter()
                    .all(|run| run.status == RunStatus::Completed)
        })
    });
    desktop
        .window
        .get_by_role_and_label(Role::Button, "Preview notes.txt");
    desktop
        .window
        .get_by_role_and_label(Role::Button, "Preview direction.txt");
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn desktop_pastes_an_image_into_its_draft_and_sends_png_bytes_to_the_agent() {
    use egui::accesskit::Role;
    use std::sync::mpsc::sync_channel;

    let (repaint, prepared) = sync_channel(3);
    let (thumbnail, thumbnail_ready) = sync_channel(3);
    let LiveDesktop {
        _data,
        runtime,
        server,
        mut replies,
        mut desktop,
        alpha,
        beta,
        ..
    } = live_desktop_with_shell(Shell::default(), move |context| {
        context.set_repaint_observer(move |_| match std::thread::current().name() {
            Some("meridian-clipboard-image" | "meridian-attachment-preview") => {
                let _ = repaint.try_send(());
            }
            Some("meridian-attachment-thumbnail") => {
                let _ = thumbnail.try_send(());
            }
            _ => {}
        });
    });
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("Review this ");
    desktop.window.event(egui::Event::Paste("diagram".into()));
    desktop.draw();
    assert_eq!(
        desktop.window.state().composer_text(),
        Some("Review this diagram")
    );

    let pixels = [
        egui::Color32::from_rgb(0, 12, 255),
        egui::Color32::from_rgba_unmultiplied(255, 0, 0, 128),
    ];
    let image = Arc::new(egui::ColorImage::new([2, 1], pixels.to_vec()));
    desktop.window.event(egui::Event::PasteImage(image.clone()));
    desktop.draw();
    desktop.open("Beta thread", &beta);
    prepared.recv_timeout(Duration::from_secs(3)).unwrap();
    desktop.draw();
    assert!(
        desktop
            .window
            .query_by_label("Remove Pasted image.png")
            .is_none()
    );
    desktop.open("Alpha thread", &alpha);
    desktop.window.get_by_label("Remove Pasted image.png");
    thumbnail_ready
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
    desktop.draw();
    assert_inline_image(&desktop, "Pasted image.png");
    desktop.window.get_by_role(Role::MultilineTextInput).click();
    desktop.draw();
    let portrait = egui::ColorImage::filled([3, 4], egui::Color32::GREEN);
    desktop
        .window
        .event(egui::Event::PasteImage(Arc::new(portrait)));
    desktop.draw();
    prepared.recv_timeout(Duration::from_secs(3)).unwrap();
    desktop.draw();
    thumbnail_ready
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
    desktop.draw();
    let first = assert_inline_image(&desktop, "Pasted image.png");
    let second = assert_inline_image(&desktop, "Pasted image 2.png");
    assert!(
        (first.top() - second.top()).abs() <= 0.5 && first.right() <= second.left(),
        "both previews should share a row without overlap: {first:?} {second:?}"
    );
    desktop.click("Remove Pasted image 2.png");
    desktop.click("Preview Pasted image.png");
    prepared.recv_timeout(Duration::from_secs(3)).unwrap();
    desktop.draw();
    desktop
        .window
        .get_by_role_and_label(Role::Image, "Preview of Pasted image.png, 2 × 1 pixels");
    assert!(desktop.window.query_by_label("Next attachment").is_none());
    desktop.click("Close preview");
    desktop.click("Send");

    let started = next_run(&runtime, &mut replies);
    assert_eq!(started.thread_id, alpha);
    assert_eq!(started.prompt, "Review this diagram");
    let [file] = started.attachments.as_slice() else {
        panic!("expected one pasted image")
    };
    assert_eq!(file.metadata.name, "Pasted image.png");
    assert_eq!(file.metadata.media_type, "image/png");
    let png = std::fs::read(&file.path).unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap();
    let mut decoded = [0; 8];
    let info = reader.next_frame(&mut decoded).unwrap();
    assert_eq!((info.width, info.height), (2, 1));
    assert_eq!(decoded, [0, 12, 255, 255, 255, 0, 0, 128]);
    started
        .steps
        .send(ReplyStep::Text("I see the image"))
        .unwrap();
    desktop.wait_for_text("I see the image");
    thumbnail_ready
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
    desktop.draw();
    assert_inline_image(&desktop, "Pasted image.png");
    assert!(desktop.window.query_by_label_contains("tok/s").is_none());

    started.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("completed response in transcript", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state.turn_items.iter().any(|item| {
                item.kind == TurnItemKind::AssistantMessage
                    && item.status == meridian_core::domain::TurnItemStatus::Completed
            })
        })
    });
    desktop.window.get_by_label_contains("tok/s avg");
    assert_inline_image(&desktop, "Pasted image.png");
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

fn assert_inline_image(desktop: &Desktop, name: &str) -> egui::Rect {
    let button = desktop
        .window
        .get_by_role_and_label(egui::accesskit::Role::Button, &format!("Preview {name}"))
        .rect();
    let output = desktop.window.output();
    let thumbnails = desktop
        .window
        .ctx
        .tessellate(output.shapes.clone(), output.pixels_per_point);
    assert!(
        thumbnails.iter().any(|shape| {
            let egui::epaint::Primitive::Mesh(mesh) = &shape.primitive else {
                return false;
            };
            let rect = mesh.calc_bounds();
            mesh.texture_id != egui::TextureId::default()
                && rect.width() >= 40.0
                && rect.height() >= 24.0
                && button.contains_rect(rect)
                && shape.clip_rect.expand(0.5).contains_rect(rect)
        }),
        "the inline preview button for {name} must paint the whole thumbnail"
    );
    button
}

#[test]
fn desktop_previews_draft_and_saved_attachment_carousels() {
    use egui::accesskit::Role;
    use std::sync::mpsc::sync_channel;

    let files = tempfile::tempdir().unwrap();
    let diagram = files.path().join("diagram.png");
    let notes = files.path().join("notes.txt");
    let image = image::RgbaImage::from_pixel(3, 2, image::Rgba([101, 31, 202, 255]));
    image.save(&diagram).unwrap();
    std::fs::write(&notes, "Check the purple diagram.").unwrap();
    let selection = vec![diagram.clone(), notes.clone()];
    let (repaint, loaded) = sync_channel(4);
    let (thumbnail, thumbnail_ready) = sync_channel(4);
    let LiveDesktop {
        _data,
        runtime,
        server,
        mut replies,
        mut desktop,
        alpha,
        ..
    } = live_desktop_with_shell(
        Shell::default().with_file_picker(Box::new(move || selection.clone())),
        move |context| {
            context.set_repaint_observer(move |_| match std::thread::current().name() {
                Some("meridian-attachment-preview") => {
                    let _ = repaint.try_send(());
                }
                Some("meridian-attachment-thumbnail") => {
                    let _ = thumbnail.try_send(());
                }
                _ => {}
            })
        },
    );
    let await_preview = |desktop: &mut Desktop| {
        loaded.recv_timeout(Duration::from_secs(4)).unwrap();
        desktop.draw();
    };
    desktop.open("Alpha thread", &alpha);
    desktop.click("Attach files");
    thumbnail_ready
        .recv_timeout(Duration::from_secs(4))
        .unwrap();
    desktop.draw();
    let tile = assert_inline_image(&desktop, "diagram.png");
    let card = desktop.window.get_by_label("Preview notes.txt").rect();
    let editor = desktop.window.get_by_role(Role::MultilineTextInput).rect();
    assert!(
        tile.bottom() <= editor.top() && card.bottom() <= editor.top(),
        "draft attachments sit above the message text: {tile:?} {card:?} {editor:?}"
    );
    assert_eq!(
        tile.height(),
        card.height(),
        "image and file tiles share a row height"
    );
    thumbnail_ready
        .recv_timeout(Duration::from_secs(4))
        .unwrap();
    desktop.draw();
    desktop.click("Preview diagram.png");
    await_preview(&mut desktop);
    desktop.window.get_by_label("1 of 2");
    desktop
        .window
        .get_by_label("Preview of diagram.png, 3 × 2 pixels");
    assert!(
        desktop
            .window
            .get_by_label("Previous attachment")
            .accesskit_node()
            .is_disabled()
    );

    desktop.window.key_press(egui::Key::ArrowRight);
    desktop.draw();
    await_preview(&mut desktop);
    desktop.window.get_by_label("2 of 2");
    desktop.window.get_by_label("Check the purple diagram.");
    assert!(
        desktop
            .window
            .get_by_label("Next attachment")
            .accesskit_node()
            .is_disabled()
    );
    desktop.window.key_press(egui::Key::Escape);
    desktop.draw();
    assert!(desktop.window.query_by_label("Close preview").is_none());
    desktop.window.get_by_label("Remove diagram.png");
    desktop.click("Send");
    let sent = next_run(&runtime, &mut replies);
    assert_eq!(sent.attachments.len(), 2);
    std::fs::remove_file(&diagram).unwrap();
    std::fs::remove_file(&notes).unwrap();
    sent.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("saved attachment gallery", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state
                .runs
                .iter()
                .any(|run| run.status == RunStatus::Completed)
        })
    });
    thumbnail_ready
        .recv_timeout(Duration::from_secs(4))
        .unwrap();
    desktop.draw();
    assert_inline_image(&desktop, "diagram.png");
    desktop.click("Preview notes.txt");
    await_preview(&mut desktop);
    desktop.window.get_by_label("2 of 2");
    desktop.window.get_by_label("Check the purple diagram.");
    desktop.click("Previous attachment");
    await_preview(&mut desktop);
    desktop
        .window
        .get_by_role_and_label(Role::Image, "Preview of diagram.png, 3 × 2 pixels");
    desktop.click("Close preview");
    assert!(desktop.window.query_by_label("Close preview").is_none());
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn desktop_renders_pdf_pages_and_file_details_in_the_same_carousel() {
    use egui::accesskit::Role;
    use std::sync::mpsc::sync_channel;

    let files = tempfile::tempdir().unwrap();
    let pdf = files.path().join("sample.pdf");
    let binary = files.path().join("fixture.bin");
    std::fs::write(&pdf, meridian_testkit::two_page_pdf()).unwrap();
    std::fs::write(&binary, [0, 1, 2, 255]).unwrap();
    let selection = vec![pdf.clone(), binary];
    let (repaint, loaded) = sync_channel(4);
    let LiveDesktop {
        _data,
        runtime,
        server,
        mut replies,
        mut desktop,
        alpha,
        ..
    } = live_desktop_with_shell(
        Shell::default().with_file_picker(Box::new(move || selection.clone())),
        move |context| {
            context.set_repaint_observer(move |_| {
                if std::thread::current().name() == Some("meridian-attachment-preview") {
                    let _ = repaint.try_send(());
                }
            })
        },
    );
    let await_preview = |desktop: &mut Desktop, label: &str| {
        loaded.recv_timeout(Duration::from_secs(5)).unwrap();
        desktop.draw();
        desktop.window.get_by_role_and_label(Role::Image, label);
    };
    desktop.open("Alpha thread", &alpha);
    desktop.click("Attach files");
    desktop.click("Preview sample.pdf");
    await_preview(&mut desktop, "Page 1 of 2: sample.pdf");
    desktop.window.get_by_label("1 of 2");
    desktop.click("Fit width");
    desktop.window.get_by_label("Fit page");
    desktop.click("Fit page");
    desktop.click("Next page");
    await_preview(&mut desktop, "Page 2 of 2: sample.pdf");
    assert!(
        desktop
            .window
            .get_by_label("Next page")
            .accesskit_node()
            .is_disabled()
    );
    desktop.click("Next attachment");
    loaded.recv_timeout(Duration::from_secs(5)).unwrap();
    desktop.draw();
    desktop.window.get_by_label("BIN file · 4 bytes");
    desktop.window.get_by_label("Save a copy");
    assert!(desktop.window.query_by_label("Next page").is_none());
    desktop.click("Previous attachment");
    await_preview(&mut desktop, "Page 1 of 2: sample.pdf");
    desktop.click("Close preview");
    desktop.click("Send");
    let sent = next_run(&runtime, &mut replies);
    assert_eq!(sent.attachments.len(), 2);
    std::fs::remove_file(&pdf).unwrap();
    sent.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("saved PDF preview", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state
                .runs
                .iter()
                .any(|run| run.status == RunStatus::Completed)
        })
    });
    desktop.click("Preview sample.pdf");
    await_preview(&mut desktop, "Page 1 of 2: sample.pdf");
    desktop.click("Next page");
    await_preview(&mut desktop, "Page 2 of 2: sample.pdf");
    desktop.window.key_press(egui::Key::Escape);
    desktop.draw();
    assert!(desktop.window.query_by_label("Close preview").is_none());
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn desktop_queues_cancels_steers_and_resumes_live_followups() {
    use egui::accesskit::Role;

    let LiveDesktop {
        _data,
        runtime,
        orchestration,
        server,
        mut replies,
        mut desktop,
        alpha,
        ..
    } = live_desktop();
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("First prompt");
    desktop.click("Send");
    let first = next_run(&runtime, &mut replies);
    first
        .steps
        .send(ReplyStep::Text("First is running"))
        .unwrap();
    desktop.wait_for_text("First is running");

    desktop.type_message("First in queue");
    desktop.window.key_press(egui::Key::Enter);
    desktop.draw();
    wait_for_prompt_status(&mut desktop, "First in queue", RunStatus::Queued);
    desktop.type_message("Steer this queued prompt");
    desktop.click("Queue message");
    wait_for_prompt_status(&mut desktop, "Steer this queued prompt", RunStatus::Queued);
    desktop
        .window
        .get_by_role_and_label(
            Role::Button,
            "Steer queued message “Steer this queued prompt”",
        )
        .click();
    desktop.draw();
    desktop.wait_for_text("First is running | steered with Steer this queued prompt");
    wait_for_prompt_status(
        &mut desktop,
        "Steer this queued prompt",
        RunStatus::Completed,
    );

    desktop.type_message("Second in queue");
    desktop.click("Queue message");
    wait_for_prompt_status(&mut desktop, "Second in queue", RunStatus::Queued);
    desktop.type_message("Remove this queued prompt");
    desktop.click("Queue message");
    wait_for_prompt_status(&mut desktop, "Remove this queued prompt", RunStatus::Queued);
    desktop
        .window
        .get_by_role_and_label(
            Role::Button,
            "Cancel queued message “Remove this queued prompt”",
        )
        .click();
    desktop.draw();
    wait_for_prompt_status(
        &mut desktop,
        "Remove this queued prompt",
        RunStatus::Cancelled,
    );
    assert!(
        desktop
            .window
            .query_by_label("Remove this queued prompt")
            .is_none()
    );

    desktop.type_message("Steer this draft");
    desktop
        .window
        .key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    desktop.draw();
    desktop.wait_for_text(
        "First is running | steered with Steer this queued prompt | steered with Steer this draft",
    );
    wait_for_prompt_status(&mut desktop, "Steer this draft", RunStatus::Completed);
    desktop.type_message("Provider rejects this steer");
    desktop.click("Steer active turn");
    wait_for_prompt_status(
        &mut desktop,
        "Provider rejects this steer",
        RunStatus::Steering,
    );
    wait_for_prompt_status(
        &mut desktop,
        "Provider rejects this steer",
        RunStatus::Queued,
    );
    desktop.type_message("Provider loses this acknowledgment");
    desktop.click("Steer active turn");
    wait_for_prompt_status(
        &mut desktop,
        "Provider loses this acknowledgment",
        RunStatus::Failed,
    );
    desktop
        .window
        .get_by_label_contains("Steering delivery could not be confirmed");
    assert!(
        replies.try_recv().is_err(),
        "queued prompts leave the provider turn alone"
    );
    first.steps.send(ReplyStep::Text(" and finishes")).unwrap();
    first.steps.send(ReplyStep::Finish).unwrap();

    let next = next_run(&runtime, &mut replies);
    assert_eq!(next.prompt, "First in queue");
    next.steps.send(ReplyStep::Finish).unwrap();
    let next = next_run(&runtime, &mut replies);
    assert_eq!(next.prompt, "Second in queue");
    wait_for_prompt_status(&mut desktop, "Second in queue", RunStatus::Running);
    desktop.click("Stop the agent");
    wait_for_prompt_status(&mut desktop, "Second in queue", RunStatus::Interrupted);
    desktop.window.get_by_label("Queue paused");
    assert!(replies.try_recv().is_err(), "Stop holds later queued work");
    desktop.click("Resume queue");
    let next = next_run(&runtime, &mut replies);
    assert_eq!(next.prompt, "Provider rejects this steer");
    wait_for_prompt_status(
        &mut desktop,
        "Provider rejects this steer",
        RunStatus::Running,
    );
    desktop.type_message("After a failed turn");
    desktop.click("Queue message");
    wait_for_prompt_status(&mut desktop, "After a failed turn", RunStatus::Queued);
    next.steps.send(ReplyStep::Fail).unwrap();
    wait_for_prompt_status(
        &mut desktop,
        "Provider rejects this steer",
        RunStatus::Failed,
    );
    desktop.window.get_by_label("Queue paused");
    desktop.click("Resume queue");
    let next = next_run(&runtime, &mut replies);
    assert_eq!(next.prompt, "After a failed turn");
    next.steps.send(ReplyStep::Finish).unwrap();
    wait_for_prompt_status(&mut desktop, "After a failed turn", RunStatus::Completed);

    let state = runtime.block_on(orchestration.load_thread(alpha)).unwrap();
    for text in ["Steer this queued prompt", "Steer this draft"] {
        assert!(
            state
                .messages
                .iter()
                .any(|message| message.text == text
                    && message.run_id.as_ref() == Some(&first.run_id))
        );
    }
    let first_reply = state
        .turn_items
        .iter()
        .find(|item| {
            item.run_id.as_ref() == Some(&first.run_id)
                && item.kind == TurnItemKind::AssistantMessage
        })
        .unwrap();
    let first_queued_prompt = state
        .turn_items
        .iter()
        .find(|item| item.text.as_deref() == Some("First in queue"))
        .unwrap();
    assert!(first_reply.ordinal < first_queued_prompt.ordinal);
    assert_eq!(state.active_run(), None);
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

fn wait_for_prompt_status(desktop: &mut Desktop, text: &str, status: RunStatus) {
    desktop.wait(&format!("{text} to become {status:?}"), |model| {
        model.thread.as_ref().is_some_and(|state| {
            state
                .messages
                .iter()
                .find(|message| message.role == MessageRole::User && message.text == text)
                .is_some_and(|message| {
                    state.runs.iter().any(|run| {
                        run.trigger_message_id.as_ref() == Some(&message.id) && run.status == status
                    })
                })
        })
    });
}

#[test]
fn switching_live_threads_preserves_both_runs_and_stop_targets_only_the_current_thread() {
    let LiveDesktop {
        _data,
        runtime,
        orchestration,
        server,
        mut replies,
        mut desktop,
        alpha,
        beta,
    } = live_desktop();
    let mut next_run = || next_run(&runtime, &mut replies);
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("Start Alpha");
    desktop.click("Send");
    let a = next_run();
    assert_eq!(a.thread_id, alpha);
    a.steps.send(ReplyStep::Text("Alpha started")).unwrap();
    desktop.wait_for_text("Alpha started");
    desktop.type_message("Draft stays with Alpha");
    assert_eq!(
        desktop.window.state().composer_text(),
        Some("Draft stays with Alpha")
    );
    desktop.window.get_by_label("Stop the agent");

    desktop.open("Beta thread", &beta);
    assert!(
        desktop
            .window
            .query_by_label_contains("Alpha started")
            .is_none()
    );
    assert_eq!(
        desktop.window.state().model.thread_status(&alpha),
        ThreadStatus::Working
    );
    assert_eq!(desktop.window.state().composer_text(), Some(""));
    desktop.type_message("Start Beta");
    desktop.click("Send");
    let b = next_run();
    assert_eq!(b.thread_id, beta);
    b.steps.send(ReplyStep::Text("Beta started")).unwrap();
    desktop.wait_for_text("Beta started");
    a.steps
        .send(ReplyStep::Text(" and continued in the background"))
        .unwrap();
    // Deliberately queue three loads before reading any of their responses.
    desktop.click("Alpha thread");
    desktop.click("Beta thread");
    desktop.click("Alpha thread");
    desktop.wait_for_text("Alpha started and continued in the background");
    assert_eq!(
        desktop
            .window
            .state()
            .model
            .thread
            .as_ref()
            .unwrap()
            .active_run()
            .unwrap()
            .id,
        a.run_id
    );
    assert_eq!(
        desktop.window.state().composer_text(),
        Some("Draft stays with Alpha")
    );

    desktop.open("Beta thread", &beta);
    a.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("Alpha finished in the background", |model| {
        model.thread_status(&alpha) == ThreadStatus::Idle
    });
    desktop.wait_for_text("Beta started");
    desktop.open("Alpha thread", &alpha);
    desktop.wait_for_text("Alpha started and continued in the background");
    desktop.click("Send");
    let stopped = next_run();
    assert_eq!(stopped.thread_id, alpha);
    stopped
        .steps
        .send(ReplyStep::Text("This reply will be stopped"))
        .unwrap();
    desktop.wait_for_text("This reply will be stopped");
    desktop.type_message("Keep another draft");
    desktop.click("Stop the agent");
    desktop.wait("only Alpha was stopped", |model| {
        model.thread_status(&alpha) == ThreadStatus::Idle
            && model.thread_status(&beta) == ThreadStatus::Working
    });
    assert_eq!(
        desktop.window.state().composer_text(),
        Some("Keep another draft")
    );
    desktop.open("Beta thread", &beta);
    b.steps
        .send(ReplyStep::Text(" and finished normally"))
        .unwrap();
    b.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait_for_text("Beta started and finished normally");
    desktop.wait("Beta finished", |model| {
        model.thread_status(&beta) == ThreadStatus::Idle
    });

    runtime.block_on(async {
        let alpha = orchestration.load_thread(alpha).await.unwrap();
        let beta = orchestration.load_thread(beta).await.unwrap();
        assert_eq!(
            alpha
                .runs
                .iter()
                .map(|run| (run.id.clone(), run.status))
                .collect::<Vec<_>>(),
            [
                (a.run_id, RunStatus::Completed),
                (stopped.run_id, RunStatus::Interrupted)
            ]
        );
        assert_eq!(
            beta.runs
                .iter()
                .map(|run| (run.id.clone(), run.status))
                .collect::<Vec<_>>(),
            [(b.run_id, RunStatus::Completed)]
        );
        assert_eq!(
            final_reply(&beta),
            Some("Beta started and finished normally")
        );
        server.shutdown().await.unwrap();
    });
}

#[test]
fn desktop_edits_a_queued_followup_and_the_agent_receives_the_new_text() {
    use egui::accesskit::Role;

    let LiveDesktop {
        _data,
        runtime,
        server,
        mut replies,
        mut desktop,
        alpha,
        ..
    } = live_desktop();
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("First prompt");
    desktop.click("Send");
    let first = next_run(&runtime, &mut replies);
    first
        .steps
        .send(ReplyStep::Text("First is running"))
        .unwrap();
    desktop.wait_for_text("First is running");

    desktop.type_message("Summarize the crates");
    desktop.window.key_press(egui::Key::Enter);
    desktop.draw();
    wait_for_prompt_status(&mut desktop, "Summarize the crates", RunStatus::Queued);
    desktop.click("Edit queued message “Summarize the crates”");
    desktop
        .window
        .query_all_by_role(Role::MultilineTextInput)
        .find(|node| node.accesskit_node().is_focused())
        .expect("the queued message editor has focus")
        .type_text(" in one line each");
    desktop.draw();
    desktop.window.key_press(egui::Key::Enter);
    desktop.draw();
    wait_for_prompt_status(
        &mut desktop,
        "Summarize the crates in one line each",
        RunStatus::Queued,
    );
    desktop.wait_until("the editor to close after the save", |desktop| {
        desktop.window.query_by_label("Cancel edit").is_none()
    });
    desktop.window.get_by_role_and_label(
        Role::Button,
        "Edit queued message “Summarize the crates in one line each”",
    );

    first.steps.send(ReplyStep::Finish).unwrap();
    let edited = next_run(&runtime, &mut replies);
    assert_eq!(edited.prompt, "Summarize the crates in one line each");
    wait_for_prompt_status(
        &mut desktop,
        "Summarize the crates in one line each",
        RunStatus::Running,
    );
    assert!(
        desktop
            .window
            .query_by_label_contains("Edit queued message")
            .is_none(),
        "a started message can no longer be edited"
    );
    edited.steps.send(ReplyStep::Finish).unwrap();
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[cfg(unix)]
#[test]
fn file_inspector_follows_tool_diffs_and_reply_links_over_the_real_connection() {
    use egui::accesskit::Role;
    use serde_json::json;

    let LiveDesktop {
        _data,
        runtime,
        server,
        mut desktop,
        alpha,
        beta,
        mut replies,
        ..
    } = live_desktop_with_shell(Shell::default().with_local_editor(true), |_| {});
    let path = _data.path().join("notes.txt");
    let contents = format!(
        "current file body\nsecond line\n{}final file line\n",
        "\n".repeat(137)
    );
    std::fs::write(&path, &contents).unwrap();
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("Inspect and summarize the workspace");
    desktop.click("Send");
    let turn = next_run(&runtime, &mut replies);
    for (title, payload) in [
        (
            "notes.txt",
            json!({"kind":"read","locations":[{"path":"notes.txt","line":0}]}),
        ),
        (
            "Edit notes.txt",
            json!({"kind":"edit","changes":[{"path":"notes.txt","diff":"@@ -1 +1 @@\n-before\n+after\n"}]}),
        ),
        (
            "Edit another.txt",
            json!({"kind":"edit","changes":[{"path":"another.txt","diff":"@@ -1 +1 @@\n-old\n+new\n"}]}),
        ),
    ] {
        turn.steps.send(ReplyStep::Tool(title, payload)).unwrap();
    }
    let reply = "Open [the final line](notes.txt#L140) for context.";
    turn.steps.send(ReplyStep::Text(reply)).unwrap();
    turn.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("tool calls and final reply", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state
                .turn_items
                .iter()
                .filter(|item| item.kind == TurnItemKind::ToolCall)
                .count()
                == 3
                && final_reply(state) == Some(reply)
                && state
                    .runs
                    .iter()
                    .any(|run| run.status == RunStatus::Completed)
        })
    });
    desktop.window.set_size(egui::vec2(1280.0, 820.0));
    desktop.draw();
    desktop.click("View file: notes.txt");
    desktop.wait_until("the inspector opens", |desktop| {
        desktop.window.query_by_label("Close file viewer").is_some()
    });
    desktop.wait_until("the current file contents", |desktop| {
        desktop.window.query_by_label("current file body").is_some()
    });
    assert!(
        desktop
            .window
            .query_by_label_contains("Read-only")
            .is_some(),
        "the file view must say it is read-only"
    );
    let first = desktop.window.get_by_label("current file body").rect();
    let second = desktop.window.get_by_label("second line").rect();
    assert_eq!(
        second.top() - first.top(),
        20.0,
        "virtual and painted row pitch must match"
    );
    let editor = desktop
        .window
        .get_all_by_role(Role::Button)
        .find(|node| {
            node.accesskit_node().label().is_some_and(|label| {
                label == "Loading local editors"
                    || label.starts_with("Open in ")
                    || label.starts_with("No local editor")
            })
        })
        .expect("the editor control is present");
    if editor
        .accesskit_node()
        .label()
        .is_some_and(|label| label.starts_with("Open in "))
    {
        let menu = desktop.window.get_by_label("Choose editor").rect();
        assert_eq!((editor.rect().width(), menu.width()), (36.0, 24.0));
    } else {
        assert_eq!(editor.rect().width(), 60.0);
    }
    assert!(
        desktop
            .window
            .query_by_role_and_label(Role::Button, "Open in IDE")
            .is_none(),
        "the temporary wide editor button must not appear"
    );
    assert_eq!(
        desktop
            .window
            .get_all_by_role(Role::MultilineTextInput)
            .count(),
        1
    );
    desktop.click("Close file viewer");

    desktop.click("File changes: Edit notes.txt");
    desktop.click("View diff: notes.txt");
    desktop.window.get_by_label("after");
    desktop.click("Back to changed files");
    desktop.window.get_by_label("2 files in this thread");
    desktop.click("another.txt");
    desktop.window.get_by_label("new");
    desktop.window.set_size(egui::vec2(860.0, 560.0));
    desktop.draw();
    for label in ["Close file viewer", "Send"] {
        let rect = desktop.window.get_by_label(label).rect();
        assert!(
            rect.left() >= 0.0 && rect.right() <= 860.0,
            "{label}: {rect:?}"
        );
    }
    let editor = desktop
        .window
        .get_all_by_role(Role::Button)
        .find(|node| {
            node.accesskit_node().label().is_some_and(|label| {
                label == "Loading local editors"
                    || label.starts_with("Open in ")
                    || label.starts_with("No local editor")
            })
        })
        .expect("the editor control is present");
    let rect = editor.rect();
    assert!(
        rect.left() >= 0.0 && rect.right() <= 860.0,
        "editor control: {rect:?}"
    );
    // The footer may collapse the middle of a long path to fit; its label
    // stays the whole path.
    let workspace_path = desktop
        .window
        .get_by_label(_data.path().to_str().unwrap())
        .rect();
    assert!(
        workspace_path.left() >= 0.0 && workspace_path.right() <= 860.0,
        "composer footer workspace path must stay in bounds: {workspace_path:?}"
    );
    desktop.click("Close file viewer");
    desktop.window.set_size(egui::vec2(1280.0, 820.0));
    desktop.draw();
    desktop.window.get_by_label("the final line").scroll_to_me();
    desktop.draw();
    desktop.window.get_by_label("the final line").click();
    desktop.draw();
    desktop.window.get_by_label("Close file viewer");
    desktop.wait_until("the file opened from the reply", |desktop| {
        desktop
            .window
            .query_by_label("final file line")
            .is_some_and(|node| {
                let rect = node.rect();
                rect.top() > 0.0 && rect.bottom() <= 820.0
            })
    });
    desktop.open("Beta thread", &beta);
    assert!(desktop.window.query_by_label("Close file viewer").is_none());
    assert_eq!(std::fs::read_to_string(path).unwrap(), contents);
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn file_inspector_previews_markdown_and_images_inside_and_outside_the_workspace() {
    use egui::accesskit::Role;
    use serde_json::json;

    let LiveDesktop {
        _data,
        runtime,
        server,
        mut desktop,
        alpha,
        mut replies,
        ..
    } = live_desktop();
    std::fs::write(
        _data.path().join("RELEASE.md"),
        "# Release notes\n\n- Faster **sidebar**\n",
    )
    .unwrap();
    // Agents often save screenshots outside the project, as in /tmp.
    let elsewhere = tempfile::tempdir().unwrap();
    let image_path = elsewhere.path().join("crop-2.png");
    let mut png = std::io::Cursor::new(vec![]);
    image::RgbaImage::from_pixel(6, 4, image::Rgba([40, 120, 220, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    std::fs::write(&image_path, png.into_inner()).unwrap();
    let image_path = image_path.to_str().unwrap().to_owned();

    desktop.open("Alpha thread", &alpha);
    desktop.type_message("Write the release notes and take a screenshot");
    desktop.click("Send");
    let turn = next_run(&runtime, &mut replies);
    turn.steps
        .send(ReplyStep::Tool(
            "RELEASE.md",
            json!({"kind":"read","locations":[{"path":"RELEASE.md"}]}),
        ))
        .unwrap();
    turn.steps
        .send(ReplyStep::Tool(
            "crop-2.png",
            json!({"kind":"read","locations":[{"path": image_path}]}),
        ))
        .unwrap();
    turn.steps.send(ReplyStep::Text("Done.")).unwrap();
    turn.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("both reads", |model| {
        model.thread.as_ref().is_some_and(|state| {
            final_reply(state) == Some("Done.")
                && state
                    .turn_items
                    .iter()
                    .filter(|item| item.kind == TurnItemKind::ToolCall)
                    .count()
                    == 2
        })
    });
    desktop.window.set_size(egui::vec2(1280.0, 820.0));
    desktop.draw();

    desktop.click("View file: RELEASE.md");
    desktop.wait_until("the rendered Markdown", |desktop| {
        desktop.window.query_by_label("Release notes").is_some()
    });
    desktop.click("Raw");
    desktop.window.get_by_label("# Release notes");
    desktop.click("Close file viewer");

    desktop.click(&format!("View file: {image_path}"));
    desktop.wait_until("the decoded image", |desktop| {
        desktop
            .window
            .query_by_label_contains("PNG · 6 × 4")
            .is_some()
    });
    let image = desktop
        .window
        .get_by_role_and_label(Role::Image, "crop-2.png")
        .rect();
    assert!(image.width() > 0.0 && image.height() > 0.0, "{image:?}");
    assert!(desktop.window.query_by_label("Can’t load file").is_none());
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn context_meter_follows_live_usage_reports_and_stays_with_its_thread() {
    use egui::accesskit::Role;

    let LiveDesktop {
        _data,
        runtime,
        orchestration,
        server,
        mut replies,
        mut desktop,
        alpha,
        beta,
    } = live_desktop();
    let meter = |desktop: &Desktop, label: &str| {
        desktop
            .window
            .query_by_role_and_label(Role::ProgressIndicator, label)
            .is_some()
    };
    desktop.open("Alpha thread", &alpha);
    assert!(
        desktop
            .window
            .query_by_label_contains("context used")
            .is_none()
    );
    desktop.type_message("Measure the context");
    desktop.click("Send");
    let turn = next_run(&runtime, &mut replies);
    turn.steps
        .send(ReplyStep::Usage(106_000, Some(250_000)))
        .unwrap();
    desktop.wait_until("the first usage report", |desktop| {
        meter(desktop, "42% (106K / 250K) context used")
    });
    turn.steps
        .send(ReplyStep::Usage(212_500, Some(250_000)))
        .unwrap();
    desktop.wait_until("the meter to follow the next report", |desktop| {
        meter(desktop, "85% (212K / 250K) context used")
    });
    let meter_rect = desktop
        .window
        .get_by_role_and_label(Role::ProgressIndicator, "85% (212K / 250K) context used")
        .rect();
    assert!(
        meter_rect.left() >= 0.0 && meter_rect.right() <= 860.0,
        "the meter fits the minimum window: {meter_rect:?}"
    );
    turn.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("the turn to finish", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state
                .runs
                .iter()
                .all(|run| run.status == RunStatus::Completed)
        })
    });

    desktop.open("Beta thread", &beta);
    assert!(
        desktop
            .window
            .query_by_label_contains("context used")
            .is_none(),
        "usage belongs to the thread that reported it"
    );
    desktop.open("Alpha thread", &alpha);
    desktop.wait_until("the saved usage after reopening", |desktop| {
        meter(desktop, "85% (212K / 250K) context used")
    });
    let saved = runtime
        .block_on(orchestration.load_thread(alpha.clone()))
        .unwrap()
        .thread
        .unwrap()
        .context_usage;
    assert_eq!(
        saved,
        Some(meridian_core::domain::ContextUsage::new(
            212_500,
            Some(250_000)
        ))
    );
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

/// What must hold on every frame while the agents list refreshes: the list
/// stays, nothing moves and no extra layout pass is spent.
fn assert_agents_still(desktop: &Desktop, search: egui::Rect, row: egui::Rect, frame: usize) {
    use egui::accesskit::Role;
    let window = &desktop.window;
    assert!(
        window.query_by_label("Loading").is_none(),
        "frame {frame} shows Loading"
    );
    assert_eq!(
        window.get_by_role(Role::TextInput).rect(),
        search,
        "frame {frame}"
    );
    let switch = window.get_by_label("Disable Codex");
    assert_eq!(switch.rect(), row, "frame {frame}");
    assert!(
        !switch.accesskit_node().is_disabled(),
        "frame {frame} dims the switches"
    );
    assert_eq!(
        window.output().platform_output.num_completed_passes,
        1,
        "frame {frame} laid out twice"
    );
}

#[test]
fn rescanning_agents_over_the_real_connection_keeps_every_frame_still() {
    use egui::accesskit::Role;
    use meridian_ui::client::ClientUpdate;

    let data = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(async {
        let store = Store::open(data.path().join("state.sqlite")).await.unwrap();
        let orchestration = Runtime::with_workspace(
            store,
            ProviderRegistry::default(),
            data.path().into(),
            false,
        )
        .await
        .unwrap();
        serve(
            orchestration,
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("agents-test-token".to_owned()),
            },
        )
        .await
        .unwrap()
    });
    let mut desktop = Desktop {
        // One display frame per step, so a frame drawn in the wrong state
        // is a frame this test sees.
        window: egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(|ui, shell| shell.ui(ui), Shell::default()),
        client: UiClient::connect(
            format!("http://{}", server.local_addr()),
            "agents-test-token".to_owned(),
            Arc::new(|| {}),
        ),
    };
    desktop.wait("the connection", |model| {
        model.connection == ConnectionState::Connected
    });
    desktop.click("Settings");
    desktop.click("Agents");
    desktop.wait_until("the agents from the server", |desktop| {
        desktop.window.query_by_label("Disable Codex").is_some()
    });
    // Let the list's own fade and hover easing finish.
    desktop.window.run_steps(30);
    let search = desktop.window.get_by_role(Role::TextInput).rect();
    let row = desktop.window.get_by_label("Disable Codex").rect();

    desktop
        .window
        .get_by_role_and_label(Role::Button, "Rescan")
        .click();
    let mut frame = 0;
    desktop.frame();
    assert_agents_still(&desktop, search, row, frame);
    // Every update until the server answers the rescan, then the provider
    // list it sends after one, each followed by the frame it produces.
    let mut answered = false;
    while !answered {
        let update = desktop.next_update("the rescan answer");
        if let ClientUpdate::AgentsChanged { result, .. } = &update {
            assert!(result.is_ok(), "{result:?}");
            answered = true;
        }
        desktop.window.state_mut().apply(update);
        frame += 1;
        desktop.frame();
        assert_agents_still(&desktop, search, row, frame);
    }
    let update = desktop.next_update("the provider list after the rescan");
    assert!(matches!(update, ClientUpdate::Providers(_)), "{update:?}");
    desktop.window.state_mut().apply(update);
    frame += 1;
    desktop.frame();
    assert_agents_still(&desktop, search, row, frame);

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn reloading_a_file_over_the_real_connection_keeps_it_on_screen_until_the_new_copy_arrives() {
    use meridian_ui::client::ClientUpdate;
    use serde_json::json;

    let LiveDesktop {
        _data,
        runtime,
        server,
        mut desktop,
        alpha,
        mut replies,
        ..
    } = live_desktop();
    let path = _data.path().join("notes.txt");
    std::fs::write(&path, "first draft\n").unwrap();
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("Read the notes");
    desktop.click("Send");
    let turn = next_run(&runtime, &mut replies);
    turn.steps
        .send(ReplyStep::Tool(
            "notes.txt",
            json!({"kind":"read","locations":[{"path":"notes.txt"}]}),
        ))
        .unwrap();
    turn.steps.send(ReplyStep::Text("Read them.")).unwrap();
    turn.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait_for_text("Read them.");
    desktop.window.set_size(egui::vec2(1280.0, 820.0));
    desktop.draw();
    desktop.click("View file: notes.txt");
    desktop.wait_until("the first draft", |desktop| {
        desktop.window.query_by_label("first draft").is_some()
    });
    let text = desktop.window.get_by_label("first draft").rect();

    std::fs::write(&path, "second draft\n").unwrap();
    desktop.click_once("Reload file");
    assert!(desktop.window.query_by_label("Loading file…").is_none());
    assert_eq!(desktop.window.get_by_label("first draft").rect(), text);
    loop {
        let update = desktop.next_update("the reloaded file");
        let file = matches!(&update, ClientUpdate::WorkspaceFile { .. });
        desktop.window.state_mut().apply(update);
        desktop.frame();
        if file {
            break;
        }
        assert!(desktop.window.query_by_label("Loading file…").is_none());
        assert_eq!(desktop.window.get_by_label("first draft").rect(), text);
    }
    assert!(desktop.window.query_by_label("first draft").is_none());
    assert_eq!(
        desktop.window.get_by_label("second draft").rect().top(),
        text.top()
    );

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

/// The glyphs painted inside the terminal surface, one line per cell row.
fn terminal_screen(desktop: &Desktop) -> String {
    let Some(surface) = desktop.window.query_by_label("Terminal output") else {
        return String::new();
    };
    let surface = surface.rect();
    let mut cells = desktop
        .window
        .output()
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text)
                if surface.contains(text.pos) && text.galley.text().chars().count() <= 2 =>
            {
                Some((
                    text.pos.y.round() as i32,
                    text.pos.x.round() as i32,
                    text.galley.text().to_owned(),
                ))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    cells.sort();
    // Bold cells are painted twice, a fraction of a point apart.
    cells.dedup_by(|next, kept| next.0 == kept.0 && (next.1 - kept.1).abs() <= 1);
    let mut screen = String::new();
    let mut row = None;
    for (y, _, glyph) in cells {
        if row.is_some_and(|row| row != y) {
            screen.push('\n');
        }
        row = Some(y);
        screen.push_str(&glyph);
    }
    screen
}

fn terminal_key(desktop: &mut Desktop, key: egui::Key) {
    desktop.window.event(egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    desktop.draw();
}

fn terminal_type(desktop: &mut Desktop, text: &str) {
    desktop.window.event(egui::Event::Text(text.to_owned()));
    desktop.draw();
}

/// Opens the thread's terminal and waits until its shell has drawn something.
fn open_live_terminal(desktop: &mut Desktop) {
    desktop.click("Terminal");
    desktop.wait_until("a live shell prompt", |desktop| {
        desktop.window.query_by_label("Live").is_some()
            && !terminal_screen(desktop).trim().is_empty()
    });
}

/// Applies client updates until the painted terminal contains `needle`.
fn wait_for_terminal_text(desktop: &mut Desktop, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !terminal_screen(desktop).contains(needle) {
        let update = desktop
            .client
            .updates
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|_| {
                panic!(
                    "timed out waiting for {needle:?} in the terminal; screen:\n{}",
                    terminal_screen(desktop)
                )
            });
        desktop.window.state_mut().apply(update);
        desktop.draw();
    }
}

#[test]
fn the_terminal_runs_a_real_shell_with_completion_history_and_focus_kept() {
    let LiveDesktop {
        _data,
        runtime: _runtime,
        server,
        mut desktop,
        alpha,
        ..
    } = live_desktop();
    std::fs::write(
        _data.path().join("completion-target-file.txt"),
        "completed-through-tab\n",
    )
    .unwrap();
    desktop.open("Alpha thread", &alpha);
    open_live_terminal(&mut desktop);

    // Tab must reach the shell's completion and leave focus in the terminal.
    terminal_type(&mut desktop, "cat completion-tar");
    terminal_key(&mut desktop, egui::Key::Tab);
    terminal_key(&mut desktop, egui::Key::Enter);
    wait_for_terminal_text(&mut desktop, "completed-through-tab");

    // The arrows belong to the shell too: recall and rerun the last line.
    terminal_type(&mut desktop, "printf 'history-%s\\n' recalled");
    terminal_key(&mut desktop, egui::Key::Enter);
    wait_for_terminal_text(&mut desktop, "history-recalled");
    terminal_key(&mut desktop, egui::Key::ArrowUp);
    terminal_key(&mut desktop, egui::Key::Enter);
    desktop.wait_until("the recalled command's second run", |desktop| {
        terminal_screen(desktop).matches("history-recalled").count() == 2
    });

    terminal_type(&mut desktop, "exit");
    terminal_key(&mut desktop, egui::Key::Enter);
    desktop.wait_until("the shell to report its exit", |desktop| {
        desktop.window.query_by_label("Exited").is_some()
    });
    drop(desktop);
    _runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn a_reopened_terminal_stays_live_after_the_closed_shell_reports_its_exit() {
    use meridian_server::terminal::TerminalEvent;
    use meridian_ui::client::ClientUpdate;

    let LiveDesktop {
        _data,
        runtime,
        server,
        mut desktop,
        alpha,
        ..
    } = live_desktop();
    desktop.open("Alpha thread", &alpha);
    open_live_terminal(&mut desktop);

    // Close and reopen at once, so the old shell's last output and its exit
    // are still on the wire when the new shell attaches.
    desktop.click("Close terminal");
    desktop.click("Terminal");
    let mut opened = None;
    let mut old_exit = None;
    while opened.is_none() || old_exit.is_none() {
        let update = desktop.next_update("the new terminal and the old shell's exit");
        match &update {
            ClientUpdate::TerminalOpened {
                result: Ok(snapshot),
                ..
            } => opened = Some(snapshot.session),
            ClientUpdate::Terminal(TerminalEvent::Exit { session, .. }) => {
                old_exit = Some(*session);
            }
            _ => {}
        }
        desktop.window.state_mut().apply(update);
        desktop.draw();
    }
    assert_ne!(opened, old_exit, "the exit came from the closed shell");
    desktop.window.get_by_label("Live");
    terminal_type(&mut desktop, "printf 'fresh-%s\\n' shell");
    terminal_key(&mut desktop, egui::Key::Enter);
    wait_for_terminal_text(&mut desktop, "fresh-shell");
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn a_terminal_flood_stays_bounded_and_the_view_resyncs_to_the_end() {
    use meridian_server::terminal::TerminalEvent;
    use meridian_ui::client::ClientUpdate;

    let LiveDesktop {
        _data,
        runtime,
        orchestration,
        server,
        mut desktop,
        alpha,
        ..
    } = live_desktop();
    desktop.open("Alpha thread", &alpha);
    open_live_terminal(&mut desktop);

    // More chunks than every buffer between the shell and the view holds:
    // the server's live channel (1024), the connection's outbound queue (512)
    // and the client's update queue (256), with room for socket buffers.
    const OVERFLOW_CHUNKS: u64 = 4096;
    let mut server_side = orchestration.terminal_events();
    terminal_type(&mut desktop, "yes flood-line");
    terminal_key(&mut desktop, egui::Key::Enter);
    // The UI applies nothing meanwhile, so its bounded queue fills and this
    // connection falls behind the server.
    runtime.block_on(async {
        let mut chunks = 0;
        tokio::time::timeout(Duration::from_secs(60), async {
            while chunks < OVERFLOW_CHUNKS {
                match server_side.recv().await {
                    Ok(TerminalEvent::Output { .. }) => chunks += 1,
                    Ok(TerminalEvent::Exit { .. }) => panic!("the shell exited"),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        chunks += skipped;
                    }
                    Err(error) => panic!("terminal events closed: {error}"),
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("only {chunks} chunks of flood output"));
    });
    // The client is blocked on its full queue, so stop the flood and print an
    // end marker through the server instead.
    let stop = |text: &str| {
        use base64::Engine as _;
        orchestration
            .terminal_input(meridian_server::terminal::TerminalInput {
                thread_id: alpha.clone(),
                data: base64::engine::general_purpose::STANDARD.encode(text),
            })
            .unwrap();
    };
    stop("\x03");
    stop("printf 'flood-%s\\n' finished\n");

    let mut resynced = false;
    let deadline = Instant::now() + Duration::from_secs(30);
    while !terminal_screen(&desktop).contains("flood-finished") {
        let update = desktop
            .client
            .updates
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the view to reach the end of the flood");
        resynced |= matches!(update, ClientUpdate::TerminalSyncRequired);
        desktop.window.state_mut().apply(update);
        // Like the app, apply what is queued before painting a frame.
        while let Ok(update) = desktop.client.updates.try_recv() {
            resynced |= matches!(update, ClientUpdate::TerminalSyncRequired);
            desktop.window.state_mut().apply(update);
        }
        desktop.draw();
    }
    assert!(
        resynced,
        "the client kept up with the whole flood, so this never tested overflow"
    );
    desktop.window.get_by_label("Live");
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}
