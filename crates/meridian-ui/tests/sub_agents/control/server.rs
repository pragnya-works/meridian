use super::super::*;
use super::{Window, fields, write, written};
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{MessageInput, TerminalRunStatus};
use meridian_provider::{
    ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent,
    ProviderRegistry, ProviderTurnRequest, SteerDelivery, SubAgentMessage,
};
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::UiClient;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

#[derive(Default)]
struct Delegating {
    told: Mutex<Vec<String>>,
    stopped: Mutex<bool>,
    change: Notify,
}

#[async_trait::async_trait]
impl ProviderDriver for Delegating {
    fn instance_id(&self) -> &str {
        "replay"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "replay".into(),
            display_name: "Delegating".into(),
            driver: "test".into(),
            capabilities: ProviderCapabilities {
                stop_sub_agents: true,
                message_sub_agents: true,
                ..Default::default()
            },
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let (thread_id, run_id) = (request.thread.id, request.run.id);
        let launch = TurnItemId::new();
        let update = |id: &TurnItemId, parent: Option<&TurnItemId>, kind, status, text: &str| {
            let is_call = kind == TurnItemKind::ToolCall;
            ProviderEvent::TurnItemUpdate {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                item_id: id.clone(),
                parent_item_id: parent.cloned(),
                kind,
                status,
                title: is_call.then(|| text.to_owned()),
                text: (!is_call).then(|| text.to_owned()),
                payload: is_call.then(|| json!({"kind": "other", "launchesAgent": true})),
                append_text: false,
            }
        };
        let (call, said) = (TurnItemKind::ToolCall, TurnItemKind::AssistantMessage);
        let send = async |event| events.send(event).await.unwrap();
        send(ProviderEvent::TurnStarted {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        })
        .await;
        send(update(
            &launch,
            None,
            call.clone(),
            TurnItemStatus::Streaming,
            "Audit",
        ))
        .await;
        let mut repeated = 0;
        loop {
            let change = self.change.notified();
            let told = self.told.lock().unwrap().get(repeated).cloned();
            if let Some(text) = told {
                repeated += 1;
                let text = format!("Heard: {text}");
                let (id, done) = (TurnItemId::new(), TurnItemStatus::Completed);
                send(update(&id, Some(&launch), said.clone(), done, &text)).await;
                continue;
            }
            if *self.stopped.lock().unwrap() {
                break;
            }
            change.await;
        }
        send(update(
            &launch,
            None,
            call,
            TurnItemStatus::Cancelled,
            "Audit",
        ))
        .await;
        send(ProviderEvent::TurnFinished {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            status: TerminalRunStatus::Completed,
            error: None,
        })
        .await;
        Ok(())
    }

    async fn stop_sub_agent(
        &self,
        _thread_id: &ThreadId,
        _run_id: &RunId,
        _launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        *self.stopped.lock().unwrap() = true;
        self.change.notify_waiters();
        Ok(SteerDelivery::Accepted)
    }

    async fn message_sub_agent(
        &self,
        _thread_id: &ThreadId,
        _run_id: &RunId,
        _launch: &TurnItemId,
        message: SubAgentMessage<'_>,
    ) -> Result<SteerDelivery, ProviderError> {
        self.told.lock().unwrap().push(message.text.to_owned());
        self.change.notify_waiters();
        Ok(SteerDelivery::Accepted)
    }
}

fn until(window: &mut Window, client: &UiClient, what: &str, done: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        window.run_steps(2);
        for command in window.state_mut().take_commands() {
            client.send(command);
        }
        if done(window) {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let update = client.updates.recv_timeout(left);
        let update = update.unwrap_or_else(|_| panic!("timed out waiting for {what}"));
        window.state_mut().apply(update);
    }
}

#[test]
fn writing_to_and_stopping_a_sub_agent_reaches_the_agent_behind_a_real_server() {
    let folder = tempfile::tempdir().unwrap();
    let agent = Arc::new(Delegating::default());
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let thread_id = ThreadId::new();
    let server = tokio.block_on(async {
        let mut providers = ProviderRegistry::default();
        providers.register(agent.clone());
        let store = Store::open_in_memory().await.unwrap();
        let runtime = Runtime::new(store, providers).await.unwrap();
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Project".into(),
                workspace_root: folder.path().display().to_string(),
            })
            .await
            .unwrap();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Work".into(),
                model_selection: ModelSelection {
                    provider_instance_id: "replay".into(),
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
                    text: "go".into(),
                    attachments: vec![],
                    output_schema: None,
                }),
            })
            .await
            .unwrap();
        let config = TransportConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            auth_token: Some("token".into()),
        };
        serve(runtime, config).await.unwrap()
    });
    let address = format!("http://{}", server.local_addr());
    let client = UiClient::connect(address, "token".into(), Arc::new(|| {}));
    let mut window = Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, shell: &mut Shell| shell.ui(ui),
            Shell::default().with_motion(Motion::Reduced),
        );
    until(&mut window, &client, "the thread", |window| {
        !window.state().model.threads.is_empty() && !window.state().model.providers.is_empty()
    });
    for command in window.state_mut().model.select_thread(thread_id) {
        client.send(command);
    }
    until(&mut window, &client, "the sub-agent", |window| {
        window.query_by_label("Sub-agent: Audit").is_some()
    });
    click(&mut window, "Sub-agent: Audit");

    for text in ["check the lexer", "and the parser"] {
        write(&mut window, text);
        window.key_press(egui::Key::Enter);
        let heard = format!("Heard: {text}");
        until(&mut window, &client, "its answer", |window| {
            shows(window, &heard)
        });
    }
    until(&mut window, &client, "the confirmations", |window| {
        !shows(window, "Sending…")
    });
    assert_eq!(
        *agent.told.lock().unwrap(),
        ["check the lexer", "and the parser"]
    );
    assert_eq!(written(&window), "");

    click(&mut window, "Stop this sub-agent");
    until(&mut window, &client, "the stop", |window| {
        shows(window, "Stopped")
    });
    assert!(*agent.stopped.lock().unwrap());
    assert_eq!(fields(&window), 1);
}
