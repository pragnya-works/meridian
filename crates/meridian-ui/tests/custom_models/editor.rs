use super::{
    connected_shell, harness, is_disabled, key_length, open_editor, replace, saved_model, value,
};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_server::custom_models::{ApiKey, CustomModelSettings, CustomReasoning, ModelProtocol};
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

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
    assert!(
        harness
            .get_by_role_and_label(Role::TextInput, "Custom ID")
            .accesskit_node()
            .is_disabled()
    );
    harness.get_by_label("Threads use this ID, so it can't change.");
    assert_eq!(key_length(harness, "API key"), 0);
    harness.get_by_label("Remove the saved key");
    assert!(
        harness
            .query_by_label("Send key as a bearer token")
            .is_none()
    );
}

fn change_and_test(harness: &mut Harness<'_, Shell>) {
    assert!(is_disabled(harness, "Save changes"));
    assert!(!is_disabled(harness, "Test connection"));

    replace(harness, "Endpoint URL", "https://models.example/v2");
    assert!(!is_disabled(harness, "Save changes"));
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

    assert!(is_disabled(harness, "Saving…"));
    harness.key_press(egui::Key::Escape);
    harness.run();
    harness.get_by_label("Edit custom model");
    assert!(harness.state_mut().take_commands().is_empty());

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

    replace(&mut harness, "Display name", "Renamed Coder");
    assert!(save(&mut harness) == ApiKey::Saved);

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
