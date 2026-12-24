use super::support::{provider, shell_with_thread};
use super::{harness, steps};
use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use meridian_ui::client::{ClientCommand, ClientUpdate};

#[test]
fn clicking_send_dispatches_the_composer_message() {
    let (shell, _, thread) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);

    let composer = harness.get_by_role(Role::MultilineTextInput);
    composer.click();
    composer.type_text("fix the failing test");
    steps(&mut harness, 5);
    harness.get_by_label("Send").click();
    steps(&mut harness, 5);

    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::SendMessage { thread_id, text, .. }
                if *thread_id == thread.id && text == "fix the failing test"
        )),
        "unexpected commands: {commands:?}"
    );
}

#[test]
fn shift_enter_inserts_a_newline_in_the_composer() {
    let (shell, _, thread) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);

    let composer = harness.get_by_role(Role::MultilineTextInput);
    composer.click();
    composer.type_text("first line");
    steps(&mut harness, 5);
    harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    steps(&mut harness, 5);
    harness
        .get_by_role(Role::MultilineTextInput)
        .type_text("second line");
    steps(&mut harness, 5);

    assert_eq!(
        harness.state().composer_text(),
        Some("first line\nsecond line")
    );
    assert!(
        !harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::SendMessage { .. })),
        "shift+enter must not submit the draft"
    );

    harness.key_press(egui::Key::Enter);
    steps(&mut harness, 5);
    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::SendMessage { thread_id, text, .. }
                if *thread_id == thread.id && text == "first line\nsecond line"
        )),
        "unexpected commands: {commands:?}"
    );
}

#[test]
fn worktree_toggle_is_independent_of_plan_mode() {
    let (mut shell, _, _) = shell_with_thread("Existing thread");
    let mut codex = provider("codex", "Codex");
    codex.capabilities.plan_mode = true;
    shell.apply(ClientUpdate::Providers(vec![
        provider("claude", "Claude Code"),
        codex,
        provider("opencode", "OpenCode"),
        provider("team-coder", "Team Coder"),
    ]));
    let mut harness = harness(shell);
    harness.set_size(egui::vec2(860.0, 560.0));
    steps(&mut harness, 5);
    harness.get_by_label("New thread").click();
    steps(&mut harness, 5);

    assert!(harness.query_by_label("Plan").is_none());
    harness.get_by_label("Worktree off").click();
    steps(&mut harness, 5);
    harness.get_by_label("Worktree on").click();
    steps(&mut harness, 5);
    harness.get_by_label("Worktree off").click();
    steps(&mut harness, 5);

    let mut selected = "Claude Code";
    for next in ["Codex", "OpenCode", "Team Coder"] {
        harness.get_by_label(selected).click();
        steps(&mut harness, 5);
        harness.get_by_label("Agent").click();
        steps(&mut harness, 8);
        harness.get_by_label(next).click();
        steps(&mut harness, 8);
        for _ in 0..2 {
            harness.key_press(egui::Key::Escape);
            steps(&mut harness, 5);
        }
        harness.get_by_label("Worktree on");
        assert_eq!(harness.query_by_label("Plan").is_some(), next == "Codex");
        selected = next;
    }

    harness.get_by_label("Worktree on").click();
    steps(&mut harness, 5);
    let composer = harness.get_by_role(Role::MultilineTextInput);
    composer.click();
    composer.type_text("Change a file");
    steps(&mut harness, 5);
    harness.get_by_label("Worktree off").click_accesskit();
    harness.key_press(egui::Key::Enter);
    steps(&mut harness, 5);
    assert!(harness.state_mut().take_commands().iter().any(|command| matches!(
        command,
        ClientCommand::CreateThread(input, _)
            if input.model_selection.provider_instance_id == "team-coder" && input.worktree_isolation
    )));
}
