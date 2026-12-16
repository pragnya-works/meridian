use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::Project;
use meridian_core::ids::ProjectId;
use meridian_provider::ProviderRegistry;
use meridian_provider::{
    ModelOption, ProviderCapabilities, ProviderDescriptor, ReasoningEffortOption,
};
use meridian_server::Runtime;
use meridian_server::custom_models::{
    ApiKey, CustomModelSettings, CustomReasoning, ModelProtocol, SavedCustomModel,
};
use meridian_server::transport::{TransportConfig, serve};
use meridian_store::Store;
use meridian_ui::client::{ClientCommand, ClientUpdate, UiClient};
use meridian_ui::model::ConnectionState;
use meridian_ui::shell::Shell;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
}

fn project() -> Project {
    Project {
        id: ProjectId::new(),
        title: "Meridian".to_owned(),
        workspace_root: "/tmp/meridian".to_owned(),
        created_at: now(),
        updated_at: now(),
        archived_at: None,
    }
}

fn provider(instance_id: &str, display_name: &str) -> ProviderDescriptor {
    ProviderDescriptor {
        instance_id: instance_id.to_owned(),
        display_name: display_name.to_owned(),
        driver: format!("{instance_id}-driver"),
        capabilities: ProviderCapabilities {
            model_selection: true,
            ..ProviderCapabilities::default()
        },
    }
}

fn harness(shell: Shell) -> Harness<'static, Shell> {
    Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .build_ui_state(|ui, shell| shell.ui(ui), shell)
}

fn steps(harness: &mut Harness<'_, Shell>, count: usize) {
    for _ in 0..count {
        harness.step();
    }
}

fn value(harness: &Harness<'_, Shell>, label: &str) -> Option<String> {
    harness
        .get_by_role_and_label(Role::TextInput, label)
        .accesskit_node()
        .value()
        .map(|value| value.to_string())
}

/// The key field's text. It is masked, so only its length is visible.
fn key_length(harness: &Harness<'_, Shell>, label: &str) -> usize {
    harness
        .get_by_role_and_label(Role::PasswordInput, label)
        .accesskit_node()
        .value()
        .map_or(0, |value| value.chars().count())
}

/// Replaces a text field's contents the way a user would: select all, type.
fn replace(harness: &mut Harness<'_, Shell>, label: &str, text: &str) {
    harness
        .get_by_role_and_label(Role::TextInput, label)
        .focus();
    harness.run();
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    harness.run();
    harness
        .get_by_role_and_label(Role::TextInput, label)
        .type_text(text);
    harness.run();
    assert_eq!(value(harness, label).as_deref(), Some(text), "{label}");
}

fn is_disabled(harness: &Harness<'_, Shell>, label: &str) -> bool {
    harness
        .get_by_role_and_label(Role::Button, label)
        .accesskit_node()
        .is_disabled()
}

fn saved_model() -> SavedCustomModel {
    SavedCustomModel {
        id: "team-coder".into(),
        settings: CustomModelSettings {
            name: "Team Coder".into(),
            model: "vendor/model".into(),
            endpoint: "https://models.example/v1/".into(),
            protocol: ModelProtocol::OpenAi,
            anthropic_bearer: false,
            context_tokens: 32768,
            output_tokens: 4096,
            reasoning: CustomReasoning {
                effort: vec!["low".into(), "high".into()],
                budgets: vec![],
            },
        },
        has_api_key: true,
    }
}

/// Opens the custom models list showing `models`, then the editor for the
/// first one.
fn open_editor(harness: &mut Harness<'_, Shell>, models: Vec<SavedCustomModel>) {
    harness
        .get_by_role_and_label(Role::Button, "Custom models")
        .click();
    harness.run();
    let name = models[0].settings.name.clone();
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelsListed(Ok(models)));
    harness.run();
    harness
        .get_by_label(&format!("Edit {name}"))
        .click_accesskit();
    harness.run();
    harness.get_by_label("Edit custom model");
    harness.state_mut().take_commands();
}

fn connected_shell() -> Shell {
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    shell
}

#[test]
fn custom_model_inputs_use_the_model_search_bar_style_and_submit() {
    let mut harness = harness(connected_shell());
    harness
        .get_by_role_and_label(Role::Button, "Custom models")
        .click();
    harness.run();
    assert!(matches!(
        harness.state_mut().take_commands().as_slice(),
        [ClientCommand::ListCustomModels]
    ));
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelsListed(Ok(vec![])));
    harness.run();
    harness.get_by_label("Add custom model").click_accesskit();
    harness.run();

    let name = harness.get_by_role_and_label(Role::TextInput, "Display name");
    assert!(name.accesskit_node().is_focused());
    harness.state_mut().take_commands();

    for (index, (label, value)) in [
        ("Display name", "Team Coder"),
        ("Custom ID", "team-coder"),
        ("Endpoint URL", "https://models.example/v1"),
        ("Upstream model ID", "vendor/model"),
    ]
    .into_iter()
    .enumerate()
    {
        if index > 0 {
            harness.key_press(egui::Key::Tab);
            harness.run();
        }
        let input = harness.get_by_role_and_label(Role::TextInput, label);
        assert!(input.accesskit_node().is_focused(), "{label}");
        let bounds = input.accesskit_node().bounding_box().unwrap();
        let input_rect = egui::Rect::from_min_max(
            egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
            egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
        );
        assert!(harness.output().shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::Rect(rect) if rect.fill == meridian_ui::theme::code()
                && rect.corner_radius == egui::CornerRadius::same(meridian_ui::theme::RADIUS)
                && rect.rect.contains_rect(input_rect)
                && input_rect.left() - rect.rect.left() >= 9.0
        )));
        input.type_text(value);
        harness.run();
        assert_eq!(
            harness
                .get_by_role_and_label(Role::TextInput, label)
                .accesskit_node()
                .value()
                .as_deref(),
            Some(value)
        );
    }

    harness.get_by_label("Test connection").click_accesskit();
    harness.run();
    assert!(matches!(
        harness.state_mut().take_commands().as_slice(),
        [ClientCommand::TestCustomModel(input)]
            if input.settings.model == "vendor/model" && input.api_key == ApiKey::Keyless
    ));
    harness.get_by_label("Testing…");
    harness.get_by_label("Save model").click_accesskit();
    harness.run();
    assert!(harness.state_mut().take_commands().is_empty());
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelTested(Err(
            "The endpoint rejected the API key.".into(),
        )));
    harness.run();
    harness.get_by_label("The endpoint rejected the API key.");
    harness.get_by_label("Test connection").click_accesskit();
    harness.run();
    harness.state_mut().take_commands();
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelTested(Ok(())));
    harness.run();
    let success = "Connection works. The model answered the test request.";
    harness.get_by_label(success);
    harness
        .get_by_label("Anthropic compatible")
        .click_accesskit();
    harness.run();
    assert!(harness.query_by_label(success).is_none());

    harness
        .get_by_label("Reasoning (optional)")
        .click_accesskit();
    harness.run();
    for (label, text) in [
        ("Adaptive effort IDs", "high, max"),
        ("Thinking budgets (tokens)", "2048, 3072"),
    ] {
        harness
            .get_by_role_and_label(Role::TextInput, label)
            .focus();
        harness.run();
        harness
            .get_by_role_and_label(Role::TextInput, label)
            .type_text(text);
        harness.run();
    }

    harness.get_by_label("Save model").click_accesskit();
    harness.run();
    let commands: Vec<_> = harness
        .state_mut()
        .take_commands()
        .into_iter()
        .filter(|command| matches!(command, ClientCommand::AddCustomModel(_)))
        .collect();
    assert!(matches!(
        commands.as_slice(),
        [ClientCommand::AddCustomModel(input)]
            if input.id == "team-coder"
                && input.settings == CustomModelSettings {
                    name: "Team Coder".into(),
                    model: "vendor/model".into(),
                    endpoint: "https://models.example/v1".into(),
                    protocol: ModelProtocol::Anthropic,
                    anthropic_bearer: false,
                    context_tokens: 32768,
                    output_tokens: 4096,
                    reasoning: CustomReasoning {
                        effort: vec!["high".into(), "max".into()],
                        budgets: vec![2048, 3072],
                    },
                }
                && input.api_key.is_empty()
    ));
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelAdded(Ok("team-coder".into())));
    harness.run();
    harness.get_by_label("Team Coder was saved. Select it in the agent picker.");
    harness.get_by_label("Done").click_accesskit();
    harness.run();
    assert!(harness.query_by_label("Add custom model").is_none());
}

#[test]
fn the_editor_opens_with_every_saved_setting_and_saves_only_after_a_change() {
    let mut harness = harness(connected_shell());
    open_editor(&mut harness, vec![saved_model()]);
    assert_shows_saved_model(&harness);
    change_and_test(&mut harness);
    save_after_a_refusal(&mut harness);
}

fn assert_shows_saved_model(harness: &Harness<'_, Shell>) {
    for (label, expected) in [
        ("Display name", "Team Coder"),
        ("Custom ID", "team-coder"),
        ("Endpoint URL", "https://models.example/v1/"),
        ("Upstream model ID", "vendor/model"),
        ("Context tokens", "32768"),
        ("Max output tokens", "4096"),
        // Saved reasoning shows without opening its section.
        ("Reasoning effort IDs", "low, high"),
    ] {
        assert_eq!(
            value(harness, label).unwrap_or_default(),
            expected,
            "{label}"
        );
    }
    assert!(
        harness
            .get_by_role_and_label(Role::TextInput, "Display name")
            .accesskit_node()
            .is_focused()
    );
    // The ID names the provider threads use, so it is shown but locked.
    assert!(
        harness
            .get_by_role_and_label(Role::TextInput, "Custom ID")
            .accesskit_node()
            .is_disabled()
    );
    harness.get_by_label("Threads use this ID, so it can't change.");
    // The saved key is never shown; the field starts empty and keeps it.
    assert_eq!(key_length(harness, "API key"), 0);
    harness.get_by_label("Remove the saved key");
    assert!(
        harness
            .query_by_label("Send key as a bearer token")
            .is_none()
    );
}

/// Changes the model's settings and tests them with the saved key, then
/// enters a new key.
fn change_and_test(harness: &mut Harness<'_, Shell>) {
    // Nothing changed yet, so there is nothing to save; testing still works.
    assert!(is_disabled(harness, "Save changes"));
    assert!(!is_disabled(harness, "Test connection"));

    replace(harness, "Endpoint URL", "https://models.example/v2");
    assert!(!is_disabled(harness, "Save changes"));
    // Typing the old value back leaves nothing to save again.
    replace(harness, "Endpoint URL", "https://models.example/v1/");
    assert!(is_disabled(harness, "Save changes"));
    replace(harness, "Reasoning effort IDs", "low,high");
    assert!(
        is_disabled(harness, "Save changes"),
        "the same reasoning written differently is not a change"
    );
    replace(harness, "Display name", "  ");
    assert!(is_disabled(harness, "Save changes"));
    replace(harness, "Display name", "Team Coder");

    replace(harness, "Endpoint URL", "https://api.vendor.example/v2");
    replace(harness, "Upstream model ID", "vendor/model-2");
    replace(harness, "Max output tokens", "8192");
    replace(harness, "Reasoning effort IDs", "high, max");

    // A test uses the edited endpoint and model with the saved key.
    harness.get_by_label("Test connection").click_accesskit();
    harness.run();
    assert!(matches!(
        harness.state_mut().take_commands().as_slice(),
        [ClientCommand::TestCustomModel(test)]
            if test.id == "team-coder"
                && test.settings.endpoint == "https://api.vendor.example/v2"
                && test.settings.model == "vendor/model-2"
                && test.api_key == ApiKey::Saved
    ));
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelTested(Ok(())));
    harness.run();
    let success = "Connection works. The model answered the test request.";
    harness.get_by_label(success);
    // Changing the key invalidates that result.
    harness
        .get_by_role_and_label(Role::PasswordInput, "API key")
        .focus();
    harness.run();
    harness
        .get_by_role_and_label(Role::PasswordInput, "API key")
        .type_text("sk-new");
    harness.run();
    assert!(harness.query_by_label(success).is_none());
}

/// Saves the edits, keeps them through a refusal, and saves them again.
fn save_after_a_refusal(harness: &mut Harness<'_, Shell>) {
    harness.get_by_label("Save changes").click_accesskit();
    harness.run();
    let commands = harness.state_mut().take_commands();
    let [ClientCommand::UpdateCustomModel(edit)] = commands.as_slice() else {
        panic!("expected one edit, got {commands:?}");
    };
    assert_eq!(edit.id, "team-coder");
    assert_eq!(
        edit.settings,
        CustomModelSettings {
            endpoint: "https://api.vendor.example/v2".into(),
            model: "vendor/model-2".into(),
            output_tokens: 8192,
            reasoning: CustomReasoning {
                effort: vec!["high".into(), "max".into()],
                budgets: vec![],
            },
            ..saved_model().settings
        }
    );
    assert!(edit.api_key == ApiKey::Entered("sk-new".into()));

    // While saving, the form is locked and cannot be sent twice.
    assert!(is_disabled(harness, "Saving…"));
    harness.key_press(egui::Key::Escape);
    harness.run();
    harness.get_by_label("Edit custom model");
    assert!(harness.state_mut().take_commands().is_empty());

    // A refusal keeps the edits so they can be fixed and saved again.
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelUpdated(Err(
            "Use HTTPS or a loopback HTTP address.".into(),
        )));
    harness.run();
    harness.get_by_label("Use HTTPS or a loopback HTTP address.");
    assert_eq!(
        value(harness, "Endpoint URL").as_deref(),
        Some("https://api.vendor.example/v2")
    );
    harness.get_by_label("Save changes").click_accesskit();
    harness.run();
    assert!(matches!(
        harness.state_mut().take_commands().as_slice(),
        [ClientCommand::UpdateCustomModel(_)]
    ));
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelUpdated(Ok("team-coder".into())));
    harness.run();
    harness.get_by_label("Team Coder was updated. Changes apply from the next turn.");
    harness.get_by_label("Done").click_accesskit();
    harness.run();
    assert!(harness.query_by_label("Edit custom model").is_none());
}

#[test]
fn the_saved_key_can_be_kept_replaced_or_removed() {
    let mut harness = harness(connected_shell());
    open_editor(&mut harness, vec![saved_model()]);
    let save = |harness: &mut Harness<'_, Shell>| {
        harness.get_by_label("Save changes").click_accesskit();
        harness.run();
        let commands = harness.state_mut().take_commands();
        let [ClientCommand::UpdateCustomModel(edit)] = commands.as_slice() else {
            panic!("expected one edit, got {commands:?}");
        };
        let key = edit.api_key.clone();
        harness
            .state_mut()
            .apply(ClientUpdate::CustomModelUpdated(Err("retry".into())));
        harness.run();
        key
    };

    // Changing only the name keeps the saved key.
    replace(&mut harness, "Display name", "Renamed Coder");
    assert!(save(&mut harness) == ApiKey::Saved);

    // Removing the key hides the field and sends no key.
    harness
        .get_by_label("Remove the saved key")
        .click_accesskit();
    harness.run();
    assert!(
        harness
            .query_by_role_and_label(Role::PasswordInput, "API key")
            .is_none()
    );
    harness.get_by_label("The endpoint will be called without a key.");
    harness.get_by_label("Test connection").click_accesskit();
    harness.run();
    assert!(matches!(
        harness.state_mut().take_commands().as_slice(),
        [ClientCommand::TestCustomModel(test)] if test.api_key == ApiKey::Keyless
    ));
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelTested(Ok(())));
    harness.run();
    assert!(save(&mut harness) == ApiKey::Keyless);

    // Undoing the removal brings the field back empty, keeping the saved key.
    harness
        .get_by_label("Remove the saved key")
        .click_accesskit();
    harness.run();
    assert_eq!(key_length(&harness, "API key"), 0);
    assert!(save(&mut harness) == ApiKey::Saved);
}

#[test]
fn a_model_without_a_key_offers_an_optional_key_and_anthropic_settings() {
    let mut harness = harness(connected_shell());
    let mut model = saved_model();
    model.has_api_key = false;
    model.settings.protocol = ModelProtocol::Anthropic;
    model.settings.anthropic_bearer = true;
    model.settings.reasoning = CustomReasoning {
        effort: vec![],
        budgets: vec![2048],
    };
    open_editor(&mut harness, vec![model.clone()]);
    assert!(harness.query_by_label("Remove the saved key").is_none());
    assert_eq!(key_length(&harness, "API key (optional)"), 0);
    assert_eq!(
        value(&harness, "Thinking budgets (tokens)").as_deref(),
        Some("2048")
    );
    harness.get_by_label("Send key as a bearer token");
    assert!(is_disabled(&harness, "Save changes"));

    // Switching to OpenAI drops the Anthropic-only settings from the edit.
    harness.get_by_label("OpenAI compatible").click_accesskit();
    harness.run();
    assert!(
        harness
            .query_by_label("Send key as a bearer token")
            .is_none()
    );
    harness.get_by_label("Save changes").click_accesskit();
    harness.run();
    assert!(matches!(
        harness.state_mut().take_commands().as_slice(),
        [ClientCommand::UpdateCustomModel(edit)]
            if edit.settings.protocol == ModelProtocol::OpenAi
                && !edit.settings.anthropic_bearer
                && edit.settings.reasoning == CustomReasoning::default()
                && edit.api_key == ApiKey::Saved
    ));
}

#[test]
fn editing_is_unavailable_while_disconnected_and_a_lost_save_is_reported() {
    let mut harness = harness(connected_shell());
    open_editor(&mut harness, vec![saved_model()]);
    replace(&mut harness, "Upstream model ID", "vendor/model-2");
    harness.get_by_label("Save changes").click_accesskit();
    harness.run();
    harness.state_mut().take_commands();
    harness.state_mut().apply(ClientUpdate::Disconnected);
    harness.run();
    harness.get_by_label("Disconnected before Meridian confirmed the save.");
    assert!(is_disabled(&harness, "Save changes"));
    assert!(is_disabled(&harness, "Test connection"));
    assert_eq!(
        value(&harness, "Upstream model ID").as_deref(),
        Some("vendor/model-2")
    );
}

#[test]
fn a_saved_edit_refreshes_the_composer_catalog() {
    let mut shell = connected_shell();
    shell.apply(ClientUpdate::Projects(vec![project()]));
    shell.apply(ClientUpdate::Providers(vec![provider(
        "team-coder",
        "Team Coder",
    )]));
    shell.apply(ClientUpdate::Models {
        provider_instance_id: "team-coder".into(),
        model: None,
        result: Ok(vec![ModelOption {
            id: "meridian-gateway/model".into(),
            is_default: true,
            ..Default::default()
        }]),
    });
    let mut harness = harness(shell);
    harness.get_by_label("New thread").click();
    harness.run();
    let mut model = saved_model();
    model.settings.reasoning = CustomReasoning::default();
    open_editor(&mut harness, vec![model]);
    harness
        .get_by_label("Reasoning (optional)")
        .click_accesskit();
    harness.run();
    harness
        .get_by_role_and_label(Role::TextInput, "Reasoning effort IDs")
        .focus();
    harness.run();
    harness
        .get_by_role_and_label(Role::TextInput, "Reasoning effort IDs")
        .type_text("vendor_deep");
    harness.run();
    harness.get_by_label("Save changes").click_accesskit();
    harness.run();
    assert!(matches!(harness.state_mut().take_commands().as_slice(),
        [ClientCommand::UpdateCustomModel(input)]
            if input.id == "team-coder" && input.settings.reasoning.effort == ["vendor_deep"]));
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelUpdated(Ok("team-coder".into())));
    harness.run();
    harness.get_by_label("Done").click_accesskit();
    harness.run();
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command,
        ClientCommand::LoadModels { provider_instance_id, model: None, .. }
            if provider_instance_id == "team-coder"))
    );
    harness.state_mut().apply(ClientUpdate::Models {
        provider_instance_id: "team-coder".into(),
        model: None,
        result: Ok(vec![ModelOption {
            id: "meridian-gateway/model".into(),
            is_default: true,
            reasoning_efforts: vec![ReasoningEffortOption {
                id: "vendor_deep".into(),
                name: Some("Vendor Deep".into()),
                ..Default::default()
            }],
            ..Default::default()
        }]),
    });
    harness.run();
    harness.get_by_label("Default model").click();
    steps(&mut harness, 8);
    harness.get_by_label("Effort").click();
    steps(&mut harness, 8);
    harness.get_by_label("Vendor Deep");
}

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

    /// Applies updates from the server until `label` is on screen.
    fn wait_for(&mut self, label: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.window.query_by_label(label).is_none() {
            let update = self
                .client
                .updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out waiting for {label:?}; errors: {:?}",
                        self.window.state().model.errors
                    )
                });
            self.window.state_mut().apply(update);
            self.draw();
        }
    }

    fn click(&mut self, label: &str) {
        self.window.get_by_label(label).click_accesskit();
        self.draw();
    }
}

/// A loopback model endpoint that answers each request with a chat
/// completion and reports the request line and Authorization header.
async fn completion_endpoint(
    listener: tokio::net::TcpListener,
    seen: std::sync::mpsc::Sender<(String, Option<String>)>,
) {
    loop {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        let mut request = Vec::new();
        let mut chunk = [0; 4096];
        let (head, body_start) = loop {
            let read = socket.read(&mut chunk).await.unwrap();
            assert!(read > 0, "the request ended early");
            request.extend_from_slice(&chunk[..read]);
            if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                break (String::from_utf8(request[..end].to_vec()).unwrap(), end + 4);
            }
        };
        let header = |name: &str| {
            head.lines().skip(1).find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_owned())
            })
        };
        let length: usize = header("content-length").unwrap().parse().unwrap();
        while request.len() < body_start + length {
            let read = socket.read(&mut chunk).await.unwrap();
            assert!(read > 0, "the request body ended early");
            request.extend_from_slice(&chunk[..read]);
        }
        let line = head.lines().next().unwrap().to_owned();
        seen.send((line, header("authorization"))).unwrap();
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"OK"}}]}"#;
        socket
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    }
}

#[cfg(unix)]
#[test]
fn the_desktop_edits_a_saved_model_over_the_real_connection() {
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let key = "sk-saved-desktop-key";
    let (seen, requests) = std::sync::mpsc::channel();
    let (orchestration, server, upstream) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let upstream = listener.local_addr().unwrap();
        tokio::spawn(completion_endpoint(listener, seen));
        let settings = data.path().join("custom-models.json");
        tokio::fs::write(
            &settings,
            serde_json::json!([{
                "id": "team-coder", "name": "Team Coder", "model": "vendor/old",
                "endpoint": format!("http://{upstream}/old/v1"), "protocol": "open_ai",
                "api_key": key, "context_tokens": 32768, "output_tokens": 4096,
            }])
            .to_string(),
        )
        .await
        .unwrap();
        tokio::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o600))
            .await
            .unwrap();
        let orchestration = Runtime::with_workspace(
            Store::open_in_memory().await.unwrap(),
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
                auth_token: Some("edit-test-token".to_owned()),
            },
        )
        .await
        .unwrap();
        (orchestration, server, upstream)
    });
    let mut desktop = Desktop {
        window: Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .build_ui_state(|ui, shell| shell.ui(ui), Shell::default()),
        client: UiClient::connect(
            format!("http://{}", server.local_addr()),
            "edit-test-token".to_owned(),
            Arc::new(|| {}),
        ),
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while desktop.window.state().model.connection != ConnectionState::Connected {
        let update = desktop
            .client
            .updates
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the desktop did not connect");
        desktop.window.state_mut().apply(update);
    }
    desktop.draw();

    desktop
        .window
        .get_by_role_and_label(Role::Button, "Custom models")
        .click();
    desktop.draw();
    desktop.wait_for("Edit Team Coder");
    desktop.click("Edit Team Coder");
    assert_eq!(
        value(&desktop.window, "Endpoint URL"),
        Some(format!("http://{upstream}/old/v1/"))
    );
    let edited_endpoint = format!("http://{upstream}/new/v1");
    replace(&mut desktop.window, "Display name", "Renamed Coder");
    replace(&mut desktop.window, "Endpoint URL", &edited_endpoint);
    replace(&mut desktop.window, "Upstream model ID", "vendor/new");

    // The test reaches the edited endpoint with the key saved on the host.
    desktop.click("Test connection");
    desktop.wait_for("Connection works. The model answered the test request.");
    assert_eq!(
        requests.recv_timeout(Duration::from_secs(5)).unwrap(),
        (
            "POST /new/v1/chat/completions HTTP/1.1".to_owned(),
            Some(format!("Bearer {key}"))
        )
    );

    desktop.click("Save changes");
    desktop.wait_for("Renamed Coder was updated. Changes apply from the next turn.");
    let saved = runtime
        .block_on(orchestration.list_custom_models())
        .unwrap();
    assert_eq!(
        saved,
        [SavedCustomModel {
            id: "team-coder".into(),
            settings: CustomModelSettings {
                name: "Renamed Coder".into(),
                model: "vendor/new".into(),
                endpoint: format!("{edited_endpoint}/"),
                protocol: ModelProtocol::OpenAi,
                anthropic_bearer: false,
                context_tokens: 32768,
                output_tokens: 4096,
                reasoning: CustomReasoning::default(),
            },
            has_api_key: true,
        }]
    );
    let file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.path().join("custom-models.json")).unwrap())
            .unwrap();
    assert_eq!(file[0]["api_key"], key);

    // Reopening the list reads the edited model back from the host.
    desktop.click("Done");
    desktop
        .window
        .get_by_role_and_label(Role::Button, "Custom models")
        .click();
    desktop.draw();
    desktop.wait_for("Edit Renamed Coder");
    assert!(
        desktop.window.state().model.errors.is_empty(),
        "{:?}",
        desktop.window.state().model.errors
    );
    assert!(requests.try_recv().is_err(), "saving made no model request");
}
