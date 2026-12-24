#[path = "custom_models/desktop.rs"]
mod desktop;
#[path = "custom_models/editor.rs"]
mod editor;

use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::Project;
use meridian_core::ids::ProjectId;
use meridian_provider::{
    ModelOption, ProviderCapabilities, ProviderDescriptor, ReasoningEffortOption,
};
use meridian_server::custom_models::{
    ApiKey, CustomModelSettings, CustomReasoning, ModelProtocol, SavedCustomModel,
};
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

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

fn key_length(harness: &Harness<'_, Shell>, label: &str) -> usize {
    harness
        .get_by_role_and_label(Role::PasswordInput, label)
        .accesskit_node()
        .value()
        .map_or(0, |value| value.chars().count())
}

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
