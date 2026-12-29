use super::{Window, click, disabled, has_button};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{MessageInput, TerminalRunStatus};
use meridian_provider::{
    ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent, ProviderRegistry,
    ProviderTurnRequest, ReplayProvider,
};
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::UiClient;
use meridian_ui::shell::Shell;
use meridian_ui::theme::Motion;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct WritingAgent;

#[async_trait::async_trait]
impl ProviderDriver for WritingAgent {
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
        events
            .send(ProviderEvent::TurnStarted {
                thread_id: request.thread.id.clone(),
                run_id: request.run.id.clone(),
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        let folder = Path::new(&request.workspace_root);
        for name in ["a.txt", "new.txt"] {
            let file = folder.join(name);
            tokio::fs::write(file, "agent\n").await.unwrap();
        }
        events
            .send(ProviderEvent::TurnFinished {
                thread_id: request.thread.id,
                run_id: request.run.id,
                status: TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }
}

pub(super) fn until(
    window: &mut Window,
    client: &UiClient,
    what: &str,
    done: impl Fn(&Window) -> bool,
) {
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
        let update = client
            .updates
            .recv_timeout(left)
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
        window.state_mut().apply(update);
    }
}

fn agent_tab(window: &Window, label: &str) -> bool {
    window.query_by_role_and_label(Role::Tab, label).is_some()
}

#[test]
fn clicking_revert_and_undo_changes_the_files_on_disk_and_in_the_panel() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), "mine\n").unwrap();
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let thread_id = ThreadId::new();
    let server = tokio.block_on(async {
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(WritingAgent));
        let store = Store::open_in_memory().await.unwrap();
        let runtime = Runtime::with_workspace(store, providers, temp.path().join("data"), true)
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
                title: "Files".into(),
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
        serve(
            runtime,
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("token".into()),
            },
        )
        .await
        .unwrap()
    });
    let client = UiClient::connect(
        format!("http://{}", server.local_addr()),
        "token".into(),
        Arc::new(|| {}),
    );
    let mut window = Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, shell: &mut Shell| shell.ui(ui),
            Shell::default().with_motion(Motion::Reduced),
        );
    until(&mut window, &client, "the thread", |window| {
        !window.state().model.threads.is_empty()
    });
    for command in window.state_mut().model.select_thread(thread_id) {
        client.send(command);
    }
    let ready = |window: &Window| has_button(window, "Revert") && !disabled(window, "Revert");
    until(&mut window, &client, "the turn's card", ready);
    click(&mut window, "Changed files");
    until(&mut window, &client, "the turn's files", |window| {
        agent_tab(window, "Agent, 2 files")
    });
    click(&mut window, "a.txt");
    let taken_back = "This thread’s changes to this file were taken back. Undo on the turn’s card puts them back.";
    assert!(window.query_by_label(taken_back).is_none());

    click(&mut window, "Revert");
    until(&mut window, &client, "the review", |window| {
        has_button(window, "Revert 2 files")
    });
    window.get_by_label("a.txt, Restore");
    window.get_by_label("new.txt, Delete");
    click(&mut window, "Revert 2 files");
    until(&mut window, &client, "the revert", |window| {
        has_button(window, "Undo")
    });
    let read = || std::fs::read_to_string(folder.join("a.txt")).unwrap();
    assert_eq!(read(), "mine\n");
    assert!(!folder.join("new.txt").exists());
    window.get_by_label(taken_back);
    click(&mut window, "Back to changed files");
    assert!(agent_tab(&window, "Agent"));
    window.get_by_label("Changes reverted");
    assert!(!has_button(&window, "a.txt") && !has_button(&window, "new.txt"));

    click(&mut window, "Undo");
    until(&mut window, &client, "the undo", ready);
    assert_eq!(read(), "agent\n");
    assert!(folder.join("new.txt").exists());
    assert!(agent_tab(&window, "Agent, 2 files"));
    assert!(has_button(&window, "a.txt") && has_button(&window, "new.txt"));
}
