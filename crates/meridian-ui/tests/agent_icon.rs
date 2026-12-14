//! The agent mark beside a thread's title, driven through a real server,
//! client and window.

#[path = "support/sidebar.rs"]
mod sidebar;

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{MessageInput, TerminalRunStatus};
use meridian_provider::{
    ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent,
    ProviderRegistry, ProviderTurnRequest,
};
use meridian_server::transport::{TransportConfig, TransportHandle, serve};
use meridian_server::{CreateThreadInput, Runtime, UpdateThreadInput};
use meridian_store::Store;
use meridian_ui::client::{ClientCommand, UiClient};
use meridian_ui::model::{ConnectionState, ThreadStatus};
use meridian_ui::shell::Shell;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// A prompt the agent rejects before taking the turn.
const REFUSED: &str = "refused";

struct Agent {
    id: &'static str,
    name: &'static str,
}

#[async_trait::async_trait]
impl ProviderDriver for Agent {
    fn instance_id(&self) -> &str {
        self.id
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: self.id.to_owned(),
            display_name: self.name.to_owned(),
            driver: "test".to_owned(),
            capabilities: ProviderCapabilities::default(),
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        if request.prompt.text == REFUSED {
            return Err(ProviderError::Runtime("The agent did not start.".into()));
        }
        let thread_id = request.thread.id;
        let run_id = request.run.id;
        for event in [
            ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            },
            ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: TerminalRunStatus::Completed,
                error: None,
            },
        ] {
            events
                .send(event)
                .await
                .map_err(|_| ProviderError::EventConsumerStopped)?;
        }
        Ok(())
    }
}

/// A server over the database in `data`, and a window connected to it.
struct App {
    client: UiClient,
    window: Harness<'static, Shell>,
    server: TransportHandle,
    runtime: tokio::runtime::Runtime,
}

impl App {
    fn open(data: &Path) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let server = runtime.block_on(async {
            let store = Store::open(data.join("meridian.db")).await.unwrap();
            let mut providers = ProviderRegistry::default();
            for (id, name) in [("devin", "Devin"), ("codex", "Codex")] {
                providers.register(Arc::new(Agent { id, name }));
            }
            let orchestration = Runtime::with_workspace(store, providers, data.to_owned(), false)
                .await
                .unwrap();
            serve(
                orchestration,
                TransportConfig {
                    bind_addr: "127.0.0.1:0".parse().unwrap(),
                    auth_token: Some("ui-test-token".to_owned()),
                },
            )
            .await
            .unwrap()
        });
        let client = UiClient::connect(
            format!("http://{}", server.local_addr()),
            "ui-test-token".to_owned(),
            Arc::new(|| {}),
        );
        let window = Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), Shell::default());
        let mut app = Self {
            client,
            window,
            server,
            runtime,
        };
        app.wait_until("the server", |shell| {
            shell.model.connection == ConnectionState::Connected && shell.model.providers.len() == 2
        });
        app
    }

    fn close(self) {
        drop(self.client);
        self.runtime.block_on(self.server.shutdown()).unwrap();
    }

    fn flush(&mut self) {
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    fn wait_until(&mut self, what: &str, done: impl Fn(&Shell) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(self.window.state()) {
            self.flush();
            let remaining = deadline.saturating_duration_since(Instant::now());
            let update = self
                .client
                .updates
                .recv_timeout(remaining)
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
            self.window.state_mut().apply(update);
        }
        self.window.run_steps(5);
    }

    fn open_thread(&mut self, id: &ThreadId) {
        let commands = self.window.state_mut().model.select_thread(id.clone());
        for command in commands {
            self.client.send(command);
        }
        self.wait_until("the thread to load", |shell| {
            !shell.model.is_loading_thread()
        });
    }

    fn create_thread(&mut self, agent: &str) -> ThreadId {
        let workspace = tempfile::tempdir().unwrap().keep();
        let project_id = ProjectId::new();
        self.client.send(ClientCommand::CreateProject {
            project_id: project_id.clone(),
            title: "Icons".to_owned(),
            workspace_root: workspace.to_string_lossy().into_owned(),
        });
        let thread_id = ThreadId::new();
        self.wait_until("the project", |shell| !shell.model.projects.is_empty());
        self.client.send(ClientCommand::CreateThread(
            Box::new(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Review cache strategy".to_owned(),
                model_selection: selection(agent),
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: Some(MessageInput {
                    message_id: MessageId::new(),
                    text: "go".to_owned(),
                    attachments: vec![],
                    output_schema: None,
                }),
            }),
            vec![],
        ));
        self.open_thread(&thread_id);
        self.wait_for_turns(&thread_id, 1);
        thread_id
    }

    fn pick(&mut self, thread_id: &ThreadId, agent: &str) {
        self.client
            .send(ClientCommand::UpdateThread(Box::new(UpdateThreadInput {
                thread_id: thread_id.clone(),
                title: None,
                model_selection: Some(selection(agent)),
                runtime_mode: None,
                interaction_mode: None,
                worktree_isolation: None,
            })));
        let agent = agent.to_owned();
        self.wait_until("the picker", |shell| {
            shell.model.threads.iter().any(|thread| {
                &thread.id == thread_id && thread.model_selection.provider_instance_id == agent
            })
        });
    }

    fn send(&mut self, thread_id: &ThreadId, text: &str, turns: usize) {
        self.client.send(ClientCommand::SendMessage {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: text.to_owned(),
            files: vec![],
        });
        self.wait_for_turns(thread_id, turns);
    }

    fn wait_for_turns(&mut self, thread_id: &ThreadId, turns: usize) {
        self.wait_until("the turn to end", |shell| {
            shell.model.thread.as_ref().is_some_and(|state| {
                state.runs.len() == turns && state.runs.iter().all(|run| run.status.is_terminal())
            }) && shell.model.thread_status(thread_id) == ThreadStatus::Idle
        });
    }

    /// The marks named `label`: one in the sidebar, one beside the title.
    fn marks(&self, label: &str) -> usize {
        self.window.query_all_by_label(label).count()
    }

    /// The art drawn inside each mark named `label`.
    fn art(&self, label: &str) -> Vec<egui::TextureId> {
        self.window
            .query_all_by_label(label)
            .map(|mark| {
                let area = mark.rect();
                self.window
                    .output()
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Rect(rect) if area.contains_rect(rect.rect) => {
                            assert_ne!(
                                rect.fill,
                                egui::Color32::WHITE,
                                "tinted, so it also shows on light themes"
                            );
                            rect.brush.as_ref().map(|brush| brush.fill_texture_id)
                        }
                        _ => None,
                    })
                    .expect("a mark draws branded art")
            })
            .collect()
    }
}

fn selection(agent: &str) -> ModelSelection {
    ModelSelection {
        provider_instance_id: agent.to_owned(),
        model: None,
        options: Default::default(),
    }
}

#[test]
fn the_mark_follows_the_agent_that_ran_the_chat() {
    let data = tempfile::tempdir().unwrap();
    let mut app = App::open(data.path());
    let thread_id = app.create_thread("devin");
    assert_eq!(app.marks("Runs on Devin"), 2, "sidebar and title");
    let devin = app.art("Runs on Devin");

    app.pick(&thread_id, "codex");
    let pending = "Last ran on Devin. Next turn runs on Codex";
    assert_eq!(app.marks(pending), 2);
    assert_eq!(app.art(pending), devin, "picking does not redraw the mark");

    app.send(&thread_id, REFUSED, 2);
    assert_eq!(app.marks(pending), 2, "Codex never took that turn");

    app.send(&thread_id, "take over", 3);
    assert_eq!(app.marks("Runs on Codex"), 2);
    let codex = app.art("Runs on Codex");
    assert_ne!(codex, devin);

    app.close();
    let mut app = App::open(data.path());
    app.wait_until("the saved sidebar thread", |shell| {
        sidebar::has_thread(&shell.model, &thread_id)
    });
    assert_eq!(app.marks("Runs on Codex"), 1, "kept across a restart");
    app.open_thread(&thread_id);
    assert_eq!(app.marks("Runs on Codex"), 2);
    app.close();
}

#[test]
fn a_background_thread_updates_its_row_and_the_mark_does_not_block_clicks() {
    let data = tempfile::tempdir().unwrap();
    let mut app = App::open(data.path());
    let thread_id = app.create_thread("devin");
    app.window.state_mut().model.clear_thread_selection();
    app.window.run_steps(5);
    assert_eq!(app.marks("Runs on Devin"), 1);

    app.pick(&thread_id, "codex");
    app.client.send(ClientCommand::SendMessage {
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: "take over".to_owned(),
        files: vec![],
    });
    app.wait_until("the background turn", |shell| {
        shell.model.threads[0].agent_instance_id() == "codex"
    });
    assert_eq!(app.marks("Runs on Codex"), 1);

    app.window.get_by_label("Runs on Codex").click();
    app.window.run_steps(5);
    assert_eq!(
        app.window.state().model.selected_thread.as_ref(),
        Some(&thread_id),
        "the row opens through its mark"
    );
    app.close();
}
