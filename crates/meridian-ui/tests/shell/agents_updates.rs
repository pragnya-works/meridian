use super::steps;
use super::support::shell_with_thread;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

fn agents_inventory(names: &[(&str, &str)]) -> meridian_provider::agents::AgentInventory {
    use meridian_provider::agents::{AgentInventory, AgentOrigin, AgentRecord};
    use meridian_provider::catalog::Protocol;
    AgentInventory {
        warning: None,
        agents: names
            .iter()
            .map(|(id, name)| AgentRecord {
                id: (*id).into(),
                name: (*name).into(),
                origin: AgentOrigin::Preset,
                protocol: Protocol::Acp,
                enabled: true,
                ready: true,
                status: "Ready".into(),
                command: (*id).into(),
                args: vec!["acp".into()],
                install_hint: String::new(),
                resolved_path: Some(format!("/usr/local/bin/{id}")),
                editable: false,
                removable: false,
            })
            .collect(),
    }
}

pub(super) fn frame_harness(shell: Shell) -> Harness<'static, Shell> {
    Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, shell| shell.ui(ui), shell)
}

pub(super) fn open_agents_page(harness: &mut Harness<'_, Shell>) {
    harness.run_steps(8);
    harness
        .get_by_role_and_label(Role::Button, "Settings")
        .click();
    harness.run_steps(8);
    harness
        .get_by_role_and_label(Role::Button, "Agents")
        .click();
    harness.run_steps(8);
}

fn open_agents(
    harness: &mut Harness<'_, Shell>,
    inventory: meridian_provider::agents::AgentInventory,
) {
    open_agents_page(harness);
    harness.state_mut().take_commands();
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: meridian_ui::client::AgentChange::Reload,
        result: Ok(inventory),
    });
    steps(harness, 60);
}

#[test]
fn rescanning_agents_keeps_the_list_and_the_settings_page_still_on_every_frame() {
    let inventory = agents_inventory(&[("codex", "Codex"), ("kiro", "Kiro"), ("goose", "Goose")]);
    let (shell, _, _) = shell_with_thread("Rescan agents");
    let mut harness = frame_harness(shell);
    open_agents(&mut harness, inventory.clone());
    let title = harness.get_by_role(Role::TextInput).rect();
    let row = harness.get_by_label("Codex").rect();

    harness
        .get_by_role_and_label(Role::Button, "Rescan")
        .click();
    for frame in 0..4 {
        if frame == 3 {
            harness.state_mut().apply(ClientUpdate::AgentsChanged {
                kind: meridian_ui::client::AgentChange::Reload,
                result: Ok(inventory.clone()),
            });
        }
        harness.step();
        assert!(
            harness.query_by_label("Loading").is_none(),
            "frame {frame} shows Loading"
        );
        assert_eq!(
            harness.get_by_role(Role::TextInput).rect(),
            title,
            "frame {frame}"
        );
        assert_eq!(harness.get_by_label("Codex").rect(), row, "frame {frame}");
        assert!(
            !harness
                .get_by_label("Disable Kiro")
                .accesskit_node()
                .is_disabled(),
            "frame {frame} dims the switches for a quick rescan"
        );
    }
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents))
    );
}

#[test]
fn a_slow_rescan_shows_progress_and_locks_the_switches_until_it_answers() {
    let inventory = agents_inventory(&[("codex", "Codex"), ("kiro", "Kiro")]);
    let (shell, _, _) = shell_with_thread("Slow rescan");
    let mut harness = frame_harness(shell);
    open_agents(&mut harness, inventory.clone());
    harness
        .get_by_role_and_label(Role::Button, "Rescan")
        .click();
    harness.step();
    harness.state_mut().take_commands();
    steps(&mut harness, 30);
    harness.get_by_label("Codex");
    harness.get_by_label("Updating agents");
    assert!(
        harness
            .get_by_label("Disable Kiro")
            .accesskit_node()
            .is_disabled()
    );
    harness.get_by_label("Disable Kiro").click_accesskit();
    harness.step();
    assert!(harness.state_mut().take_commands().is_empty());

    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: meridian_ui::client::AgentChange::Reload,
        result: Err("The scan failed.".into()),
    });
    steps(&mut harness, 30);
    harness.get_by_label("Codex");
    harness.get_by_label("The scan failed.");
    assert!(harness.query_by_label("Updating agents").is_none());
    assert!(
        !harness
            .get_by_label("Disable Kiro")
            .accesskit_node()
            .is_disabled()
    );
}

#[test]
fn an_agent_error_does_not_move_the_settings_dialog() {
    let inventory = agents_inventory(&[("codex", "Codex"), ("kiro", "Kiro")]);
    let (shell, _, _) = shell_with_thread("Dialog placement");
    let mut harness = frame_harness(shell);
    open_agents(&mut harness, inventory);
    harness.get_by_label("Disable Kiro").click_accesskit();
    harness.step();
    harness.state_mut().take_commands();
    let before = harness.get_by_role_and_label(Role::Button, "Agents").rect();

    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: meridian_ui::client::AgentChange::Enable,
        result: Err("Kiro could not be turned off.".into()),
    });
    harness.step();
    harness.get_by_label("Kiro could not be turned off.");
    assert_eq!(
        harness.get_by_role_and_label(Role::Button, "Agents").rect(),
        before
    );
    assert_eq!(
        harness.output().platform_output.num_completed_passes,
        1,
        "the fixed settings dialog costs no extra layout pass"
    );
    steps(&mut harness, 30);
    assert_eq!(
        harness.get_by_role_and_label(Role::Button, "Agents").rect(),
        before
    );
}

#[test]
fn a_disconnected_agents_page_waits_and_reloads_on_reconnect() {
    let (shell, _, _) = shell_with_thread("Reconnect agents");
    let mut harness = frame_harness(shell);
    harness.state_mut().apply(ClientUpdate::Disconnected);
    open_agents_page(&mut harness);
    harness.get_by_label("Disconnected before agents could be loaded.");
    assert!(
        !harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents)),
        "a disconnected page does not ask the server to scan"
    );

    harness.state_mut().apply(ClientUpdate::Connected);
    harness.step();
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents)),
        "reconnecting reloads the open agents page"
    );
}

#[test]
fn agent_updates_continue_while_settings_shows_theme() {
    let inventory = agents_inventory(&[("codex", "Codex"), ("kiro", "Kiro")]);
    let (shell, _, _) = shell_with_thread("Keep agents fresh");
    let mut harness = frame_harness(shell);
    open_agents(&mut harness, inventory);

    harness.get_by_role_and_label(Role::Button, "Theme").click();
    harness.run_steps(8);
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: meridian_ui::client::AgentChange::Reload,
        result: Ok(agents_inventory(&[("goose", "Goose")])),
    });
    harness.step();
    harness
        .get_by_role_and_label(Role::Button, "Agents")
        .click();
    harness.run_steps(8);
    harness.get_by_label("Goose");
    assert!(harness.query_by_label("Codex").is_none());
}

#[test]
fn searching_agents_keeps_the_search_field_where_it_is() {
    let inventory = agents_inventory(&[("codex", "Codex"), ("kiro", "Kiro"), ("goose", "Goose")]);
    let (shell, _, _) = shell_with_thread("Search agents");
    let mut harness = frame_harness(shell);
    open_agents(&mut harness, inventory);
    let search = harness.get_by_role(Role::TextInput).rect().top();
    harness.get_by_role(Role::TextInput).focus();
    harness.step();
    harness.get_by_role(Role::TextInput).type_text("ki");
    harness.step();
    harness.get_by_label("Kiro");
    assert!(harness.query_by_label("Codex").is_none());
    assert_eq!(harness.get_by_role(Role::TextInput).rect().top(), search);
    harness.get_by_role(Role::TextInput).type_text("zzz");
    harness.step();
    harness.get_by_label("No matches");
    assert_eq!(harness.get_by_role(Role::TextInput).rect().top(), search);
}
