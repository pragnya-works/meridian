use super::agents_updates::frame_harness;
use super::support::shell_with_thread;
use super::transcript::markdown_item;
use super::{painted_text, steps};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{TurnItem, TurnItemKind};
use meridian_server::custom_models::{CustomModelSettings, SavedCustomModel};
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

#[test]
fn reloading_a_file_keeps_its_contents_on_screen_until_the_new_ones_arrive() {
    use meridian_ui::client::LoadedFile;

    let (mut shell, _, thread) = shell_with_thread("Reload a file");
    shell.model.thread.as_mut().unwrap().turn_items = vec![TurnItem {
        kind: TurnItemKind::ToolCall,
        title: Some("Read notes.txt".into()),
        payload: Some(serde_json::json!({"kind": "read", "locations": [{"path": "notes.txt"}]})),
        ..markdown_item(&thread, 1, "")
    }];
    let mut harness = frame_harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "View file: notes.txt")
        .click();
    steps(&mut harness, 3);
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(
                command,
                ClientCommand::LoadWorkspaceFile { path, .. } if path == "notes.txt"
            ))
    );
    let loaded = |contents: &str| ClientUpdate::WorkspaceFile {
        thread_id: thread.id.clone(),
        path: "notes.txt".into(),
        result: Ok(LoadedFile::Text {
            contents: contents.into(),
            truncated: false,
        }),
    };
    let painted = |harness: &Harness<'_, Shell>, needle: &str| {
        painted_text(harness)
            .find(|(text, _)| text.galley.job.text.contains(needle))
            .map(|(text, _)| text.pos)
    };
    harness.state_mut().apply(loaded("first draft"));
    steps(&mut harness, 2);
    let text = painted(&harness, "first draft").expect("the file is drawn");

    harness
        .get_by_role_and_label(Role::Button, "Reload file")
        .click();
    for _ in 0..3 {
        harness.step();
        assert!(harness.query_by_label("Loading file…").is_none());
        assert_eq!(painted(&harness, "first draft"), Some(text));
    }
    let commands = harness.state_mut().take_commands();
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, ClientCommand::LoadWorkspaceFile { .. }))
            .count(),
        1,
        "{commands:?}"
    );
    harness.state_mut().apply(loaded("second draft"));
    harness.step();
    assert!(painted(&harness, "second draft").is_some());
    assert!(painted(&harness, "first draft").is_none());
}

#[test]
fn reconnecting_keeps_the_saved_custom_models_on_screen() {
    let (shell, _, _) = shell_with_thread("Saved models");
    let mut harness = frame_harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Custom models")
        .click();
    harness.step();
    harness.state_mut().take_commands();
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelsListed(Ok(vec![
            SavedCustomModel {
                id: "team-coder".into(),
                settings: CustomModelSettings {
                    name: "Team Coder".into(),
                    ..CustomModelSettings::default()
                },
                has_api_key: false,
            },
        ])));
    harness.step();
    harness.get_by_label("Team Coder");

    harness.state_mut().apply(ClientUpdate::Connected);
    for _ in 0..3 {
        harness.step();
        harness.get_by_label("Team Coder");
        assert!(harness.query_by_label("Loading saved models…").is_none());
    }
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ListCustomModels))
    );
}
