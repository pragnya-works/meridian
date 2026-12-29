#[path = "shell/agents_page.rs"]
mod agents_page;
#[path = "shell/agents_updates.rs"]
mod agents_updates;
#[path = "shell/composer.rs"]
mod composer;
#[path = "shell/fork_attachments.rs"]
mod fork_attachments;
#[path = "shell/fork_details.rs"]
mod fork_details;
#[path = "shell/fork_reverts.rs"]
mod fork_reverts;
#[path = "shell/forks.rs"]
mod forks;
#[path = "shell/inspector.rs"]
mod inspector;
#[path = "shell/queue.rs"]
mod queue;
#[path = "shell/reasoning.rs"]
mod reasoning;
#[path = "shell/rewind.rs"]
mod rewind;
#[path = "shell/rewind_recovery.rs"]
mod rewind_recovery;
#[path = "shell/sidebar.rs"]
mod sidebar;
mod support;
#[path = "shell/terminal.rs"]
mod terminal;
#[path = "shell/threads.rs"]
mod threads;
#[path = "shell/transcript.rs"]
mod transcript;

use egui::accesskit::Role;
use egui::epaint::{Shape, TextShape};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_provider::ProviderDescriptor;
use meridian_ui::appearance::CustomTheme;
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;
use support::{now, provider};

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

fn custom_theme(
    id: &str,
    name: &str,
    appearance: &meridian_ui::appearance::Appearance,
) -> CustomTheme {
    let meridian = appearance.theme(meridian_ui::theme::MERIDIAN.id);
    CustomTheme {
        id: id.into(),
        name: name.into(),
        light: meridian.seed(egui::Theme::Light),
        dark: meridian.seed(egui::Theme::Dark),
    }
}

fn painted_text<'a>(
    harness: &'a Harness<'_, Shell>,
) -> impl Iterator<Item = (&'a TextShape, egui::Rect)> + 'a {
    harness.output().shapes.iter().filter_map(|entry| {
        let Shape::Text(text) = &entry.shape else {
            return None;
        };
        Some((text, entry.clip_rect))
    })
}

fn welcome(providers: Vec<ProviderDescriptor>) -> Harness<'static, Shell> {
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    shell.apply(ClientUpdate::Projects(vec![]));
    shell.apply(ClientUpdate::Providers(providers));
    let mut harness = harness(shell);
    harness.run();
    harness
}

#[test]
fn the_welcome_screen_leaves_agent_management_to_settings_once_agents_are_on() {
    let harness = welcome(vec![
        provider("replay", "Replay (offline)"),
        provider("codex", "Codex"),
    ]);
    harness.get_by_label("Agents found on this machine");
    harness.get_by_label("Codex");
    assert!(harness.query_by_label("Manage agents").is_none());
    assert!(
        harness
            .query_by_role_and_label(Role::Button, "Agents")
            .is_none(),
        "agents lives inside settings, not the sidebar"
    );
    harness.get_by_role_and_label(Role::Button, "Settings");
}

#[test]
fn the_welcome_screen_points_to_agents_when_none_are_on() {
    let mut harness = welcome(vec![provider("replay", "Replay (offline)")]);
    harness.get_by_label("No agents turned on");
    harness.get_by_label("Manage agents").click();
    harness.run();
    harness.get_by_role_and_label(Role::Button, "Rescan");
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents)),
        "Manage agents opens Settings on the Agents page"
    );
}
