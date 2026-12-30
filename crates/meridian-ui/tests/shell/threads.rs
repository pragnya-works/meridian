use super::support::{now, provider, shell_with_thread};
use super::{harness, steps};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{
    PermissionDecision, ProviderRequestKind, Run, RunStatus, RuntimeRequest, Thread,
};
use meridian_core::ids::{RunId, RuntimeRequestId};
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

#[test]
fn failed_reload_keeps_the_thread_visible_and_retryable_after_dismissal() {
    let (mut shell, _, thread) = shell_with_thread("Retry");
    let [ClientCommand::LoadThread { load_id, .. }] = shell.model.reload_thread()[..] else {
        panic!("expected a reload");
    };
    shell.apply(ClientUpdate::ThreadLoadFailed {
        thread_id: thread.id.clone(),
        load_id,
        message: "invalid response".into(),
    });
    shell.model.dismiss_error(0);
    let mut harness = harness(shell);
    harness.run();
    harness.get_by_label("This thread may be out of date.");
    harness.get_by_label("Try again").click();
    steps(&mut harness, 3);
    assert!(harness.state().model.thread.is_some());
    assert!(harness.query_by_label("Try again").is_none());
    assert!(harness.state_mut().take_commands().iter().any(|command|
        matches!(command, ClientCommand::LoadThread { thread_id, load_id: retry } if thread_id == &thread.id && *retry != load_id)
    ));
}

#[test]
fn existing_thread_shows_and_keeps_its_worktree() {
    let (mut shell, _, mut thread) = shell_with_thread("Existing thread");
    thread.model_selection.provider_instance_id = "claude".into();
    shell.apply(ClientUpdate::Providers(vec![provider(
        "claude",
        "Claude Code",
    )]));
    shell.apply(ClientUpdate::Threads(vec![thread.clone()]));
    let mut harness = harness(shell);

    harness.get_by_label("Worktree off").click();
    steps(&mut harness, 5);
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(
                command,
                ClientCommand::UpdateThread(input)
                    if input.thread_id == thread.id && input.worktree_isolation == Some(true)
            ))
    );

    let cwd = "/tmp/meridian-worktree";
    thread.worktree_path = Some(cwd.into());
    thread.model_selection.provider_instance_id = "opencode".into();
    harness.state_mut().apply(ClientUpdate::Providers(vec![
        provider("claude", "Claude Code"),
        provider("opencode", "OpenCode"),
    ]));
    harness
        .state_mut()
        .apply(ClientUpdate::Threads(vec![thread.clone()]));
    steps(&mut harness, 5);
    assert!(
        harness
            .get_by_label("Worktree on")
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(
                command,
                ClientCommand::LoadModels { provider_instance_id, cwd: Some(path), .. }
                    if provider_instance_id == "opencode" && path == cwd
            ))
    );
}

#[test]
fn clicking_allow_resolves_the_pending_approval() {
    let (mut shell, _, thread) = shell_with_thread("Approval thread");
    let run_id = RunId::new();
    let request_id = RuntimeRequestId::new();
    let mut state = shell.model.thread.clone().unwrap();
    state.runs.push(Run {
        id: run_id.clone(),
        thread_id: thread.id.clone(),
        ordinal: 1,
        status: RunStatus::Waiting,
        trigger_message_id: None,
        root_node_id: None,
        created_at: now(),
        started_at: Some(now()),
        completed_at: None,
        error: None,
        metadata: Default::default(),
    });
    state.runtime_requests.push(RuntimeRequest {
        id: request_id.clone(),
        thread_id: thread.id.clone(),
        run_id: Some(run_id),
        parent_item_id: None,
        kind: ProviderRequestKind::Command,
        prompt: "cargo test".to_owned(),
        payload: None,
        created_at: now(),
        resolved_at: None,
        decision: None,
        input_status: None,
    });
    shell.model.thread = Some(state);
    let mut harness = harness(shell);

    harness.get_by_label("Allow").click();
    steps(&mut harness, 5);

    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::ResolvePermission { thread_id: tid, request_id: rid, decision: PermissionDecision::Accept }
                if *tid == thread.id && *rid == request_id
        )),
        "unexpected commands: {commands:?}"
    );
}

#[test]
fn the_thread_menu_archives_the_thread() {
    let (shell, _, thread) = shell_with_thread("Archive me");
    let mut harness = harness(shell);

    harness.get_by_label("Thread actions").click();
    steps(&mut harness, 5);
    harness.get_by_label("Archive thread").click();
    steps(&mut harness, 5);

    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::SetArchived { thread_id, archived: true } if *thread_id == thread.id
        )),
        "unexpected commands: {commands:?}"
    );
}

fn archived_shell(title: &str) -> (Shell, Thread) {
    let (mut shell, _, mut thread) = shell_with_thread(title);
    thread.archived_at = Some(now() - chrono::TimeDelta::days(3));
    thread.updated_at = now();
    thread.worktree_path = Some("/data/worktrees/thread".to_owned());
    thread.branch = Some(format!("meridian/{}", thread.id));
    shell.apply(ClientUpdate::Threads(vec![thread.clone()]));
    (shell, thread)
}

fn deleted(thread: &Thread) -> ClientUpdate {
    ClientUpdate::Events(vec![meridian_store::StoredEvent {
        sequence: 9,
        event: meridian_core::orchestration::DomainEvent {
            id: meridian_core::ids::EventId::new(),
            thread_id: thread.id.clone(),
            run_id: None,
            occurred_at: now(),
            kind: meridian_core::orchestration::DomainEventKind::ThreadDeleted,
        },
    }])
}

#[test]
fn only_archived_threads_offer_delete_and_it_needs_confirmation() {
    let (shell, _, _) = shell_with_thread("Still active");
    let mut active = harness(shell);
    active.get_by_label("Thread actions").click();
    steps(&mut active, 5);
    active.get_by_label("Archive thread");
    assert!(active.query_by_label("Delete thread…").is_none());

    let (shell, thread) = archived_shell("Old experiment");
    let mut harness = harness(shell);
    harness.get_by_label("Thread actions").click();
    steps(&mut harness, 5);
    harness.get_by_label("Delete thread…").click();
    steps(&mut harness, 5);
    harness.get_by_label("Delete this thread?");
    harness.get_by_label_contains("including uncommitted changes");
    harness.get_by_label_contains(&format!("meridian/{}", thread.id));
    assert!(!sent_delete(&mut harness));

    harness.get_by_label("Cancel").click();
    steps(&mut harness, 5);
    assert!(harness.query_by_label("Delete this thread?").is_none());
    assert!(!sent_delete(&mut harness));

    harness.get_by_label("Thread actions").click();
    steps(&mut harness, 5);
    harness.get_by_label("Delete thread…").click();
    steps(&mut harness, 5);
    harness
        .get_by_role_and_label(Role::Button, "Delete")
        .click();
    steps(&mut harness, 5);
    let commands = harness.state_mut().take_commands();
    let deletes = commands
        .iter()
        .filter_map(|command| match command {
            ClientCommand::DeleteThread { thread_id } => Some(thread_id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        deletes,
        vec![&thread.id],
        "unexpected commands: {commands:?}"
    );
    assert!(harness.query_by_label("Delete this thread?").is_none());
}

#[test]
fn a_thread_deleted_elsewhere_leaves_the_view_and_closes_its_dialog() {
    let (shell, thread) = archived_shell("Gone soon");
    let mut harness = harness(shell);
    harness.get_by_label("Thread actions").click();
    steps(&mut harness, 5);
    harness.get_by_label("Delete thread…").click();
    steps(&mut harness, 5);
    harness.get_by_label("Delete this thread?");

    harness.state_mut().apply(deleted(&thread));
    harness
        .state_mut()
        .apply(ClientUpdate::Threads(vec![thread.clone()]));
    steps(&mut harness, 5);
    assert!(harness.query_by_label("Delete this thread?").is_none());
    assert!(harness.query_by_label("Gone soon").is_none());
    assert_eq!(harness.state().model.selected_thread, None);
    assert!(harness.state().model.thread.is_none());
    assert!(!sent_delete(&mut harness));
}

fn sent_delete(harness: &mut Harness<'_, Shell>) -> bool {
    harness
        .state_mut()
        .take_commands()
        .iter()
        .any(|command| matches!(command, ClientCommand::DeleteThread { .. }))
}

#[test]
fn renaming_from_the_thread_menu_updates_the_title() {
    let (shell, _, thread) = shell_with_thread("Old name");
    let mut harness = harness(shell);

    harness.get_by_label("Thread actions").click();
    steps(&mut harness, 5);
    harness.get_by_label("Rename thread").click();
    steps(&mut harness, 5);
    let input = harness.get_by_role(Role::TextInput);
    input.click();
    harness.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    input.type_text("New name");
    harness.key_press(egui::Key::Enter);
    steps(&mut harness, 8);

    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::UpdateThread(input)
                if input.thread_id == thread.id && input.title.as_deref() == Some("New name")
        )),
        "unexpected commands: {commands:?}"
    );
}
