use super::agents_updates::open_agents_page;
use super::harness;
use super::support::shell_with_thread;
use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use meridian_ui::client::{ClientCommand, ClientUpdate};

#[test]
fn settings_agents_page_enables_an_installed_agent() {
    use meridian_provider::agents::{AgentInventory, AgentOrigin, AgentRecord};
    use meridian_provider::catalog::Protocol;
    use meridian_ui::client::AgentChange;

    fn record(
        id: &str,
        name: &str,
        origin: AgentOrigin,
        enabled: bool,
        status: &str,
        command: &str,
        installed: bool,
    ) -> AgentRecord {
        AgentRecord {
            id: id.into(),
            name: name.into(),
            origin,
            protocol: Protocol::Acp,
            enabled,
            ready: enabled && installed,
            status: status.into(),
            command: command.into(),
            args: vec!["acp".into()],
            install_hint: String::new(),
            resolved_path: installed.then(|| format!("/usr/local/bin/{command}")),
            editable: false,
            removable: false,
        }
    }

    let inventory = AgentInventory {
        warning: None,
        agents: vec![
            record(
                "local",
                "Local agent",
                AgentOrigin::Custom,
                true,
                "Ready",
                "local-agent",
                true,
            ),
            record(
                "codex",
                "Codex",
                AgentOrigin::Preset,
                true,
                "Ready",
                "codex",
                true,
            ),
            record(
                "claude",
                "Claude Code",
                AgentOrigin::Preset,
                false,
                "Not installed",
                "claude-agent-acp",
                false,
            ),
            record(
                "goose",
                "Goose",
                AgentOrigin::Preset,
                false,
                "Installed",
                "goose",
                true,
            ),
        ],
    };

    let (shell, _, _) = shell_with_thread("Plan the agent catalog");
    let mut harness = harness(shell);
    harness.run_steps(8);
    harness
        .get_by_role_and_label(Role::Button, "Settings")
        .click();
    harness.run_steps(8);
    assert!(
        !harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents)),
        "opening Theme does not scan agents"
    );
    harness
        .get_by_role_and_label(Role::Button, "Agents")
        .click();
    harness.run_steps(8);
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents))
    );
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: AgentChange::Reload,
        result: Ok(inventory),
    });
    harness.run();
    harness.get_by_label("Local agent");
    harness.get_by_label("Disable Local agent");
    harness.get_by_label("Enable Goose");
    assert!(harness.query_by_label("Add agent").is_none());
    assert!(harness.query_by_label("Enable Claude Code").is_none());
    harness.get_by_label("Enable Goose").click_accesskit();
    harness.run();
    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| {
            matches!(command, ClientCommand::SetAgentEnabled { id, enabled: true } if id == "goose")
        }),
        "{commands:?}"
    );
}

#[test]
fn settings_agents_page_searches_disables_and_keeps_missing_agents_quiet() {
    use meridian_provider::agents::{AgentInventory, AgentOrigin, AgentRecord};
    use meridian_provider::catalog::Protocol;
    use meridian_ui::client::AgentChange;

    fn record(
        id: &str,
        name: &str,
        origin: AgentOrigin,
        enabled: bool,
        installed: bool,
    ) -> AgentRecord {
        AgentRecord {
            id: id.into(),
            name: name.into(),
            origin,
            protocol: Protocol::Acp,
            enabled,
            ready: enabled && installed,
            status: if installed {
                "Installed"
            } else {
                "Not installed"
            }
            .into(),
            command: id.into(),
            args: vec!["acp".into()],
            install_hint: String::new(),
            resolved_path: installed.then(|| format!("/usr/local/bin/{id}")),
            editable: false,
            removable: false,
        }
    }

    let inventory = AgentInventory {
        warning: None,
        agents: vec![
            record("local", "Local agent", AgentOrigin::Custom, true, true),
            record("goose", "Goose", AgentOrigin::Preset, false, true),
            record("claude", "Claude Code", AgentOrigin::Preset, false, false),
            record("pinned", "Pinned agent", AgentOrigin::Launch, true, true),
            record("broken", "Broken agent", AgentOrigin::Custom, true, false),
        ],
    };

    let (shell, _, _) = shell_with_thread("Plan the agent catalog");
    let mut harness = harness(shell);
    open_agents_page(&mut harness);
    harness.state_mut().take_commands();
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: AgentChange::Reload,
        result: Ok(inventory.clone()),
    });
    harness.run();

    harness.get_by_label("Installed");
    harness.get_by_label("Not installed");
    harness.get_by_label("Enable Goose");
    harness.get_by_label("Disable Local agent");
    harness.get_by_label("Missing");
    harness.get_by_label("Disable Broken agent");
    assert!(harness.query_by_label("Enable Claude Code").is_none());
    assert!(harness.query_by_label("Disable Pinned agent").is_none());
    assert!(harness.query_by_label("Enable Pinned agent").is_none());
    assert!(harness.query_by_label("Add agent").is_none());

    harness
        .get_by_label("Disable Local agent")
        .click_accesskit();
    harness.run();
    assert!(harness.state_mut().take_commands().iter().any(|command| {
        matches!(
            command,
            ClientCommand::SetAgentEnabled { id, enabled: false } if id == "local"
        )
    }));
    let mut disabled = inventory;
    disabled
        .agents
        .iter_mut()
        .find(|agent| agent.id == "local")
        .unwrap()
        .enabled = false;
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: AgentChange::Enable,
        result: Ok(disabled.clone()),
    });
    harness.run();

    harness
        .get_by_role_and_label(Role::Button, "Rescan")
        .click();
    harness.run();
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents))
    );
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: AgentChange::Reload,
        result: Ok(disabled),
    });
    harness.run();

    let search = harness.get_by_role(Role::TextInput);
    search.focus();
    harness.run();
    harness.get_by_role(Role::TextInput).type_text("zzzz");
    harness.run();
    harness.get_by_label("No matches");
    assert!(harness.query_by_label("Enable Goose").is_none());
    harness
        .get_by_role_and_label(Role::Button, "Clear search")
        .click();
    harness.run();
    harness.get_by_label("Enable Goose");
    assert!(harness.query_by_label("No matches").is_none());

    harness.get_by_role(Role::TextInput).focus();
    harness.run();
    harness.get_by_role(Role::TextInput).type_text("broken");
    harness.run();
    harness.get_by_label("Broken agent");
    harness.get_by_label("Missing");
    assert!(harness.query_by_label("Enable Goose").is_none());
    assert!(harness.query_by_label("Claude Code").is_none());
}
