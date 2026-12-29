use super::server::until;
use super::{Window, click, has_button};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{MessageInput, TerminalRunStatus};
use meridian_provider::{
    ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent, ProviderRegistry,
    ProviderTurnRequest, ReplayProvider,
};
use meridian_server::transport::{TransportConfig, TransportHandle, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::{ClientUpdate, UiClient};
use meridian_ui::shell::Shell;
use meridian_ui::theme::Motion;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct NotingAgent {
    told: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl ProviderDriver for NotingAgent {
    fn instance_id(&self) -> &str {
        "replay"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ReplayProvider::default().descriptor()
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let history = request.conversation.history.clone();
        self.told.lock().unwrap().push(history.unwrap_or_default());
        let word = request.prompt.text.clone();
        let (thread_id, run_id) = (request.thread.id, request.run.id);
        let gone = |_| ProviderError::EventConsumerStopped;
        events
            .send(ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .map_err(gone)?;
        let file = Path::new(&request.workspace_root).join(format!("{word}.txt"));
        tokio::fs::write(file, "agent\n").await.unwrap();
        events
            .send(ProviderEvent::AssistantDelta {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                message_id: MessageId::new(),
                text: format!("wrote {word}"),
                stream_timing: None,
            })
            .await
            .map_err(gone)?;
        events
            .send(ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(gone)
    }
}

struct Desktop {
    _temp: tempfile::TempDir,
    _tokio: tokio::runtime::Runtime,
    _server: TransportHandle,
    folder: PathBuf,
    agent: Arc<NotingAgent>,
    client: UiClient,
    window: Window,
}

impl Desktop {
    fn with_two_turns() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let thread_id = ThreadId::new();
        let agent = Arc::new(NotingAgent::default());
        let server = tokio.block_on(start(temp.path(), &folder, &thread_id, agent.clone()));
        let client = UiClient::connect(
            format!("http://{}", server.local_addr()),
            "token".into(),
            Arc::new(|| {}),
        );
        let window = Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                |ui, shell: &mut Shell| shell.ui(ui),
                Shell::default().with_motion(Motion::Reduced),
            );
        let mut desktop = Self {
            _temp: temp,
            _tokio: tokio,
            _server: server,
            folder,
            agent,
            client,
            window,
        };
        desktop.until("the thread", |window| {
            !window.state().model.threads.is_empty()
        });
        for command in desktop.window.state_mut().model.select_thread(thread_id) {
            desktop.client.send(command);
        }
        desktop.until("both replies", |window| {
            window.query_by_label("wrote two").is_some()
        });
        desktop
    }

    fn until(&mut self, what: &str, done: impl Fn(&Window) -> bool) {
        until(&mut self.window, &self.client, what, done);
    }

    fn rewind_second(&mut self, choice: &str) {
        self.until("both turns to be at rest", |window| {
            let state = window.state().model.thread.as_ref();
            let at_rest = state
                .is_some_and(|state| state.checkpoints.len() == 2 && state.active_run().is_none());
            at_rest && window.query_all_by_label("Rewind to here").count() == 2
        });
        self.window
            .query_all_by_label("Rewind to here")
            .last()
            .unwrap()
            .click();
        self.window.run_steps(4);
        click(&mut self.window, choice);
    }

    fn lose_the_answer(&mut self) {
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
        let mut held = Vec::new();
        loop {
            let update = self.client.updates.recv_timeout(Duration::from_secs(20));
            match update.expect("the server never answered") {
                ClientUpdate::ThreadRewound { result, .. } => {
                    result.unwrap();
                    break;
                }
                update => held.push(update),
            }
        }
        let shell = self.window.state_mut();
        shell.apply(ClientUpdate::Disconnected);
        shell.apply(ClientUpdate::Connected);
        for update in held {
            shell.apply(update);
        }
    }

    fn exists(&self, name: &str) -> bool {
        self.folder.join(name).exists()
    }

    fn composer(&self) -> &str {
        self.window.state().composer_text().unwrap_or_default()
    }
}

async fn start(
    home: &Path,
    folder: &Path,
    thread_id: &ThreadId,
    agent: Arc<NotingAgent>,
) -> TransportHandle {
    let mut providers = ProviderRegistry::default();
    providers.register(agent);
    let store = Store::open_in_memory().await.unwrap();
    let runtime = Runtime::with_workspace(store, providers, home.join("data"), true)
        .await
        .unwrap();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Project".into(),
            workspace_root: folder.display().to_string(),
        })
        .await
        .unwrap();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Words".into(),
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
                text: "one".into(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();
    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "two".into(),
        })
        .await
        .unwrap();
    let config = TransportConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        auth_token: Some("token".into()),
    };
    serve(runtime, config).await.unwrap()
}

#[test]
fn rewinding_in_the_window_moves_the_chat_and_the_files_and_sending_keeps_it() {
    let mut desktop = Desktop::with_two_turns();
    desktop.rewind_second("Rewind conversation and files");
    desktop.until("the first review", |window| {
        has_button(window, "Rewind and revert 1 file")
    });
    click(&mut desktop.window, "Cancel");
    desktop.until("the first review to close", |window| {
        !has_button(window, "Rewind and revert 1 file")
    });
    assert!(desktop.exists("two.txt"));
    assert_eq!(desktop.composer(), "");
    desktop.rewind_second("Rewind conversation and files");
    desktop.until("the review", |window| {
        has_button(window, "Rewind and revert 1 file")
    });
    desktop.window.get_by_label("two.txt, Delete");
    click(&mut desktop.window, "Rewind and revert 1 file");
    desktop.until("the rewind", |window| has_button(window, "Undo rewind"));
    assert!(!desktop.exists("two.txt") && desktop.exists("one.txt"));
    assert!(desktop.window.query_by_label("wrote two").is_none());
    desktop.window.get_by_label("wrote one");
    assert_eq!(desktop.composer(), "two");

    click(&mut desktop.window, "Undo rewind");
    desktop.until("the undo", |window| {
        window.query_by_label("wrote two").is_some()
    });
    assert!(desktop.exists("two.txt"));
    assert_eq!(
        std::fs::read(desktop.folder.join("two.txt")).unwrap(),
        b"agent\n"
    );
    assert_eq!(
        std::fs::read(desktop.folder.join("one.txt")).unwrap(),
        b"agent\n"
    );
    assert_eq!(desktop.composer(), "");

    desktop.rewind_second("Rewind conversation");
    desktop.until("the second rewind", |window| {
        has_button(window, "Undo rewind")
    });
    assert!(desktop.exists("two.txt"), "files stay");
    assert_eq!(desktop.composer(), "two");
    desktop.window.key_press(egui::Key::Enter);
    desktop.until("the new reply", |window| {
        window.query_by_label("wrote two").is_some() && !has_button(window, "Undo rewind")
    });
    let told = desktop.agent.told.lock().unwrap().last().cloned().unwrap();
    assert!(
        told.contains("one") && !told.contains("wrote two"),
        "{told}"
    );
}

#[test]
fn an_answer_lost_after_the_server_saved_still_moves_the_message_both_ways() {
    let mut desktop = Desktop::with_two_turns();
    desktop.rewind_second("Rewind conversation");
    desktop.lose_the_answer();
    desktop.until("the rewind", |window| has_button(window, "Undo rewind"));
    assert_eq!(desktop.composer(), "two");

    click(&mut desktop.window, "Undo rewind");
    desktop.lose_the_answer();
    desktop.until("the undo", |window| {
        window.query_by_label("wrote two").is_some()
    });
    assert_eq!(desktop.composer(), "");
}
