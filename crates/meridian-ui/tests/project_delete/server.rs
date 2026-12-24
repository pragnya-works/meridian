use super::{confirm, open_dialog};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{ProjectId, ThreadId};
use meridian_provider::ProviderRegistry;
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::UiClient;
use meridian_ui::model::{AppModel, ConnectionState};
use meridian_ui::shell::Shell;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Desktop {
    window: Harness<'static, Shell>,
    client: UiClient,
}

impl Desktop {
    fn draw(&mut self) {
        self.window.run_steps(3);
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    fn wait(&mut self, reason: &str, until: impl Fn(&AppModel) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !until(&self.window.state().model) {
            let update = self
                .client
                .updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out waiting for {reason}; errors: {:?}",
                        self.window.state().model.errors
                    )
                });
            self.window.state_mut().apply(update);
            self.draw();
        }
    }
}

#[test]
fn the_desktop_deletes_a_project_over_the_real_connection() {
    let data = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let doomed = ProjectId::new();
    let kept = ProjectId::new();
    let threads = [ThreadId::new(), ThreadId::new(), ThreadId::new()];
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
        for (project_id, title) in [(&doomed, "Doomed"), (&kept, "Kept")] {
            orchestration
                .create_project(CreateProjectInput {
                    project_id: project_id.clone(),
                    title: title.to_owned(),
                    workspace_root: data.path().display().to_string(),
                })
                .await
                .unwrap();
        }
        for (thread_id, project_id) in threads.iter().zip([&doomed, &doomed, &kept]) {
            orchestration
                .create_thread(CreateThreadInput {
                    thread_id: thread_id.clone(),
                    project_id: project_id.clone(),
                    title: "Thread".to_owned(),
                    model_selection: ModelSelection {
                        provider_instance_id: "absent".to_owned(),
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
        orchestration
            .set_thread_archived(threads[1].clone(), true)
            .await
            .unwrap();
        let server = serve(
            orchestration.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("delete-test-token".to_owned()),
            },
        )
        .await
        .unwrap();
        (orchestration, server)
    });
    let mut desktop = Desktop {
        window: Harness::builder()
            .with_size(egui::vec2(860.0, 560.0))
            .build_ui_state(|ui, shell| shell.ui(ui), Shell::default()),
        client: UiClient::connect(
            format!("http://{}", server.local_addr()),
            "delete-test-token".to_owned(),
            Arc::new(|| {}),
        ),
    };
    desktop.wait("both projects", |model| {
        model.connection == ConnectionState::Connected
            && model.projects.len() == 2
            && model.threads.len() == 3
    });

    open_dialog(&mut desktop.window, "Doomed");
    desktop
        .window
        .get_by_label_contains("“Doomed” and all 2 of its threads, archived ones included,");
    confirm(&mut desktop.window);
    desktop.draw();
    desktop.wait("the project to go", |model| {
        model.projects.len() == 1 && model.threads.len() == 1
    });
    assert!(
        desktop
            .window
            .query_by_label("Delete this project?")
            .is_none()
    );
    let model = &desktop.window.state().model;
    assert_eq!(model.projects[0].id, kept);
    assert_eq!(model.threads[0].id, threads[2]);
    assert!(model.errors.is_empty(), "{:?}", model.errors);

    let (projects, listed) = runtime.block_on(async {
        (
            orchestration.list_projects().await.unwrap(),
            orchestration.list_threads().await.unwrap(),
        )
    });
    assert_eq!(
        projects.into_iter().map(|p| p.id).collect::<Vec<_>>(),
        [kept]
    );
    assert_eq!(
        listed.into_iter().map(|t| t.id).collect::<Vec<_>>(),
        [threads[2].clone()]
    );
    assert!(data.path().exists(), "the project's folder stays");
}
