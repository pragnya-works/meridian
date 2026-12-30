#[path = "client/agents.rs"]
mod agents;
#[path = "client/attachments.rs"]
mod attachments;
#[path = "support/desktop_chat.rs"]
mod desktop;
#[path = "support/fake_server.rs"]
mod fake_server;
#[path = "client/forks.rs"]
mod forks;
#[path = "client/inspector.rs"]
mod inspector;
#[path = "client/limits.rs"]
mod limits;
#[path = "client/previews.rs"]
mod previews;
#[path = "support/proxy.rs"]
mod proxy;
#[path = "client/questions.rs"]
mod questions;
#[path = "client/recovery.rs"]
mod recovery;
#[path = "client/reports.rs"]
mod reports;
#[path = "client/terminal.rs"]
mod terminal;
#[path = "client/turns.rs"]
mod turns;

use agents::{ControlledReply, GatedProvider, NavigationProvider};
use desktop::{Desktop, final_reply};
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{
    AssistantStreamTiming, InteractionMode, ModelSelection, RuntimeMode, TurnItemKind,
};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_provider::ProviderRegistry;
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
        let deadline = Instant::now() + Duration::from_secs(60);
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
        tokio::time::timeout(Duration::from_secs(60), started)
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
        tokio::time::timeout(Duration::from_secs(60), replies.recv())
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
        let deadline = Instant::now() + Duration::from_secs(60);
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
