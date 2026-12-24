//! Searching from the window against a real server and a database on disk.

use egui::accesskit::Role;
use egui::epaint::Shape;
use egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::MessageInput;
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::UiClient;
use meridian_ui::model::ConnectionState;
use meridian_ui::shell::Shell;
use meridian_ui::theme::Motion;
use std::sync::Arc;

#[path = "support/desktop.rs"]
mod desktop;
use desktop::Desktop;

const TOKEN: &str = "palette-test-token";

async fn settle(runtime: &Runtime, thread_id: &ThreadId) {
    let mut events = runtime.subscribe_events();
    loop {
        let state = runtime.load_thread(thread_id.clone()).await.unwrap();
        if state.runs.iter().all(|run| run.completed_at.is_some()) {
            return;
        }
        // Lagging behind is fine: the state is read again.
        let _ = events.recv().await;
    }
}

async fn thread_saying(runtime: &Runtime, project_id: &ProjectId, texts: &[String]) -> ThreadId {
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            project_id: project_id.clone(),
            thread_id: thread_id.clone(),
            title: format!("Talk {}", texts.len()),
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
                text: texts[0].clone(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();
    settle(runtime, &thread_id).await;
    for text in &texts[1..] {
        runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: thread_id.clone(),
                message_id: MessageId::new(),
                text: text.clone(),
            })
            .await
            .unwrap();
        settle(runtime, &thread_id).await;
    }
    thread_id
}

fn painted(desktop: &Desktop, text: &str) -> bool {
    let window = &desktop.window;
    window.output().shapes.iter().any(|clipped| {
        let Shape::Text(shape) = &clipped.shape else {
            return false;
        };
        shape.galley.job.text.contains(text)
            && clipped
                .clip_rect
                .intersect(window.ctx.content_rect())
                .contains_rect(shape.visual_bounding_rect().shrink(1.0))
    })
}

fn type_query(desktop: &mut Desktop, text: &str) {
    desktop
        .window
        .key_press_modifiers(Modifiers::COMMAND, Key::K);
    desktop.window.run_steps(3);
    desktop.window.event(egui::Event::Text(text.to_owned()));
    desktop.window.run_steps(3);
    for command in desktop.window.state_mut().take_commands() {
        desktop.client.send(command);
    }
}

#[test]
fn a_message_far_up_a_thread_is_searched_for_and_landed_on() {
    let data = tempfile::tempdir().unwrap();
    // Nothing in the path may be read as part of a database address.
    let odd = data.path().join("data ?mode=memory #100% é");
    std::fs::create_dir(&odd).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (server, orchestration, target, other) = runtime.block_on(async {
        let store = Store::open(odd.join("state.sqlite")).await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(ReplayProvider::default()));
        let orchestration = Runtime::new(store, providers).await.unwrap();
        let project_id = ProjectId::new();
        orchestration
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Project".into(),
                workspace_root: data.path().display().to_string(),
            })
            .await
            .unwrap();
        let mut texts = (0..12)
            .map(|index| format!("filler number {index}"))
            .collect::<Vec<_>>();
        texts[1] = "where the PELICAN nests".into();
        let target = thread_saying(&orchestration, &project_id, &texts).await;
        let other = thread_saying(&orchestration, &project_id, &["nothing to see".into()]).await;
        let server = serve(
            orchestration.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some(TOKEN.to_owned()),
            },
        )
        .await
        .unwrap();
        (server, orchestration, target, other)
    });
    let mut desktop = Desktop {
        window: egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                |ui, shell: &mut Shell| shell.ui(ui),
                Shell::default().with_motion(Motion::Reduced),
            ),
        client: UiClient::connect(
            format!("http://{}", server.local_addr()),
            TOKEN.to_owned(),
            Arc::new(|| {}),
        ),
    };
    desktop.wait("the threads", |model| {
        model.connection == ConnectionState::Connected && model.threads.len() == 2
    });
    desktop.open("Talk 1", &other);

    type_query(&mut desktop, "pelican");
    // The newest message saying it, the agent's answer or the question.
    desktop.wait_until("the message found", |desktop| painted(desktop, "PELICAN"));
    desktop.window.key_press(Key::Enter);
    desktop.draw();
    desktop.wait("the thread", |model| {
        model
            .thread
            .as_ref()
            .and_then(|state| state.thread.as_ref())
            .is_some_and(|loaded| loaded.id == target)
    });
    desktop.window.run_steps(5);
    assert!(painted(&desktop, "where the PELICAN nests"));
    assert!(
        !painted(&desktop, "filler number 11"),
        "the view is still at the end of the thread"
    );

    // A thread deleted elsewhere leaves the open palette.
    type_query(&mut desktop, "nothing to see");
    let listed = |desktop: &Desktop| {
        let rows = desktop.window.query_all_by_label_contains("Talk 1: ");
        rows.count()
    };
    desktop.wait_until("the other thread found", |desktop| listed(desktop) == 1);
    runtime.block_on(async {
        orchestration
            .set_thread_archived(other.clone(), true)
            .await
            .unwrap();
        orchestration.delete_thread(other.clone()).await.unwrap();
    });
    desktop.wait_until("the deleted thread gone", |desktop| listed(desktop) == 0);
    assert!(painted(&desktop, "No matches"));
    let sidebar = desktop
        .window
        .query_all_by_role_and_label(Role::Button, "Talk 1");
    assert_eq!(sidebar.count(), 0);
    assert_eq!(desktop.window.state().model.errors, Vec::<String>::new());
    runtime.block_on(server.shutdown()).unwrap();
}
