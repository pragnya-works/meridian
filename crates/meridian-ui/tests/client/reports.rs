use super::agents::ReplyStep;
use super::desktop::Desktop;
use super::{LiveDesktop, live_desktop, next_run};
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::RunStatus;
use meridian_provider::ProviderRegistry;
use meridian_server::Runtime;
use meridian_server::transport::{TransportConfig, serve};
use meridian_store::Store;
use meridian_ui::client::UiClient;
use meridian_ui::model::ConnectionState;
use meridian_ui::shell::Shell;
use std::sync::Arc;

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
