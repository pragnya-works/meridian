//! End to end: an ACP agent that reports its models and reasoning levels only
//! after its session starts, as Kiro CLI does, shown in the desktop composer.
//!
//! Everything is real except the agent's script: the desktop shell and
//! client, the WebSocket server, the ACP provider, and a child agent process
//! speaking ACP over stdio. This binary is that agent when started with
//! `MERIDIAN_ACP_MOCK_AGENT`, which is why it has no test harness: stdout
//! must carry only JSON-RPC.

#[path = "../../meridian-provider/src/bin/acp_mock_agent.rs"]
mod mock_agent;

use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{InteractionMode, MessageRole, ModelSelection, RuntimeMode};
use meridian_core::ids::{ProjectId, ThreadId};
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::{ClientUpdate, UiClient};
use meridian_ui::model::{AppModel, ModelCatalog};
use meridian_ui::shell::Shell;
use std::sync::Arc;
use std::time::{Duration, Instant};

const AGENT: &str = "late-agent";

fn main() {
    // This binary doubles as the mock ACP agent, so it cannot use the Rust
    // test harness. Teach nextest's libtest-compatible list call about the
    // single test without changing the real run path.
    if std::env::args().any(|arg| arg == "--list") {
        if !std::env::args().any(|arg| arg == "--ignored") {
            println!("desktop_shows_models_an_agent_reports_after_its_session_starts: test");
        }
        return;
    }
    if std::env::var_os("MERIDIAN_ACP_MOCK_AGENT").is_some() {
        mock_agent::main();
        return;
    }
    desktop_shows_models_an_agent_reports_after_its_session_starts();
    println!("test desktop_shows_models_an_agent_reports_after_its_session_starts ... ok");
}

struct Desktop {
    window: egui_kittest::Harness<'static, Shell>,
    client: UiClient,
    last_was_providers: bool,
}

impl Desktop {
    fn draw(&mut self) {
        self.window.run_steps(3);
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    /// Applies client updates until the drawn window satisfies `until`.
    fn wait_until(&mut self, reason: &str, until: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        self.draw();
        while !until(self) {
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
            // A catalog change reloads the models; the provider list it
            // re-read must land first so capabilities never lag the models.
            if matches!(update, ClientUpdate::ProviderChanged(_)) {
                assert!(
                    self.last_was_providers,
                    "provider change applied before its provider list"
                );
            }
            self.last_was_providers = matches!(update, ClientUpdate::Providers(_));
            self.window.state_mut().apply(update);
            self.draw();
        }
    }

    fn model(&self) -> &AppModel {
        &self.window.state().model
    }

    fn has_button(&self, label: &str) -> bool {
        self.window
            .query_by_role_and_label(egui::accesskit::Role::Button, label)
            .is_some()
    }

    fn click(&mut self, label: &str) {
        self.window
            .get_by_role_and_label(egui::accesskit::Role::Button, label)
            .click();
        self.draw();
    }

    /// Whether the button `label` speaks a value containing `part`.
    fn reads(&self, label: &str, part: &str) -> bool {
        self.window
            .query_by_role_and_label(egui::accesskit::Role::Button, label)
            .is_some_and(|button| {
                button
                    .accesskit_node()
                    .value()
                    .is_some_and(|value| value.contains(part))
            })
    }

    fn model_ids(&self) -> Vec<String> {
        match self.model().models(AGENT) {
            Some(ModelCatalog::Ready(models)) => {
                models.iter().map(|model| model.id.clone()).collect()
            }
            _ => vec![],
        }
    }

    /// Opens the model menu, reads which of `names` it lists, and closes it.
    fn menu_lists(&mut self, names: &[&str]) -> Vec<bool> {
        self.click("Default model");
        let listed = names
            .iter()
            .map(|name| self.window.query_by_label(name).is_some())
            .collect();
        self.window.key_press(egui::Key::Escape);
        self.draw();
        listed
    }
}

fn desktop_shows_models_an_agent_reports_after_its_session_starts() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let server = rt.block_on(async {
        let mut registry = ProviderRegistry::default();
        registry.register(Arc::new(ReplayProvider::default()));
        registry.register(Arc::new(AcpProvider::new(AcpProviderConfig {
            instance_id: AGENT.into(),
            display_name: "Late agent".into(),
            program: std::env::current_exe().unwrap().display().to_string(),
            args: vec![],
            env: vec![
                ("MERIDIAN_ACP_MOCK_AGENT".into(), "1".into()),
                ("MOCK_LATE_CONFIG".into(), "1".into()),
                ("MOCK_ACCOUNT_QUOTA".into(), "weekly".into()),
            ],
            mcp_servers: serde_json::json!([]),
        })));
        let runtime = Runtime::new(Store::open_in_memory().await.unwrap(), registry)
            .await
            .unwrap();
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Late project".into(),
                workspace_root: workspace.path().display().to_string(),
            })
            .await
            .unwrap();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: ThreadId::new(),
                project_id,
                title: "Late models".into(),
                model_selection: ModelSelection {
                    provider_instance_id: AGENT.into(),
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
        serve(
            runtime,
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("late-models-test".into()),
            },
        )
        .await
        .unwrap()
    });
    let mut desktop = Desktop {
        window: egui_kittest::Harness::builder()
            .with_size(egui::vec2(960.0, 640.0))
            .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), Shell::default()),
        client: UiClient::connect(
            format!("http://{}", server.local_addr()),
            "late-models-test".into(),
            Arc::new(|| {}),
        ),
        last_was_providers: false,
    };
    desktop.wait_until("the thread list", |desktop| {
        desktop.has_button("Late models")
    });
    desktop.click("Late models");

    // The session reply has no models; the pickers appear from the updates
    // that follow it, with the agent's final default and its levels.
    desktop.wait_until("the model and reasoning pickers", |desktop| {
        // The button names the model and, once the levels arrive, the one
        // it runs at.
        desktop.reads("Default model", "Default level")
            && desktop.model().provider(AGENT).is_some_and(|provider| {
                provider.capabilities.model_selection && provider.capabilities.reasoning_effort
            })
    });
    assert_eq!(desktop.model_ids(), ["fast", "smart"]);
    let Some(ModelCatalog::Ready(models)) = desktop.model().models(AGENT) else {
        unreachable!()
    };
    assert!(models[1].is_default, "{models:?}");
    assert_eq!(
        models[1].default_reasoning_effort.as_deref(),
        Some("balanced")
    );
    let capabilities = &desktop.model().provider(AGENT).unwrap().capabilities;
    assert!(capabilities.model_selection && capabilities.reasoning_effort);
    assert_eq!(
        desktop.menu_lists(&["Fast", "Smart", "huge"]),
        [true, true, false]
    );

    // The agent adds a model mid-session; the open composer picks it up.
    let editor = desktop
        .window
        .get_by_role(egui::accesskit::Role::MultilineTextInput);
    editor.click();
    editor.type_text("add model");
    desktop.draw();
    desktop.click("Send");
    desktop.wait_until("the reply and the new model", |desktop| {
        let replied = desktop.model().thread.as_ref().is_some_and(|state| {
            state.messages.iter().any(|message| {
                message.role == MessageRole::Assistant
                    && message.text.starts_with("acp mock: add model")
            })
        });
        replied && desktop.model_ids().iter().any(|id| id == "huge")
    });
    assert_eq!(desktop.model_ids(), ["fast", "smart", "huge"]);
    assert_eq!(desktop.menu_lists(&["huge"]), [true]);

    check_account_usage(&mut desktop);

    drop(desktop);
    rt.block_on(server.shutdown()).unwrap();
}

fn check_account_usage(desktop: &mut Desktop) {
    desktop.click("Settings");
    desktop.click("Usage");
    desktop.wait_until("account usage from the ACP process", |desktop| {
        desktop
            .window
            .query_by_label("12.34567890123456789% used")
            .is_some()
    });
    desktop.window.get_by_label("Weekly limit");
    desktop.window.get_by_label("9007199254740993 tokens used");
    assert!(desktop.window.query_by_label("5-hour limit").is_none());
    assert!(desktop.window.query_by_label("Daily limit").is_none());

    desktop.click("Refresh");
    desktop.wait_until("the refreshed reading", |desktop| {
        desktop
            .window
            .query_by_label("12.34567890123456789% used")
            .is_some()
    });
    desktop.click("Late agent");
    desktop.click("Replay (offline)");
    desktop.wait_until("the other agent's unavailable quota", |desktop| {
        desktop
            .window
            .query_by_label("Usage reporting unavailable")
            .is_some()
    });
    assert!(
        desktop
            .window
            .query_by_label("12.34567890123456789% used")
            .is_none()
    );
    desktop.click("Theme");
    assert!(
        desktop
            .window
            .query_by_label("12.34567890123456789% used")
            .is_none()
    );
}
