#[path = "project_delete/server.rs"]
mod server;

use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{
    InteractionMode, ModelSelection, Project, Run, RunStatus, RuntimeMode, Thread,
};
use meridian_core::ids::{EventId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::{DomainEvent, DomainEventKind};
use meridian_store::StoredEvent;
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
}

fn project(title: &str) -> Project {
    Project {
        id: ProjectId::new(),
        title: title.to_owned(),
        workspace_root: format!("/work/{title}"),
        created_at: now(),
        updated_at: now(),
        archived_at: None,
    }
}

fn thread(project: &Project, title: &str) -> Thread {
    Thread {
        id: ThreadId::new(),
        project_id: project.id.clone(),
        title: title.to_owned(),
        title_state: Default::default(),
        model_selection: ModelSelection {
            provider_instance_id: "replay".to_owned(),
            model: None,
            options: Default::default(),
        },
        runtime_mode: RuntimeMode::Auto,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        queue_paused: false,
        created_at: now(),
        updated_at: now(),
        archived_at: None,
        settled_at: None,
        context_usage: None,
        last_provider_instance_id: None,
        agent_session: None,
        forked_from: None,
        rewind: None,
    }
}

struct Fixture {
    doomed: Project,
    kept: Project,
    open: Thread,
    archived: Thread,
    other: Thread,
}

fn fixture() -> (Shell, Fixture) {
    let doomed = project("Doomed");
    let kept = project("Kept");
    let mut open = thread(&doomed, "Open work");
    open.worktree_path = Some("/data/worktrees/open".to_owned());
    open.branch = Some(format!("meridian/{}", open.id));
    let mut archived = thread(&doomed, "Old idea");
    archived.archived_at = Some(now());
    let other = thread(&kept, "Elsewhere");
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    shell.apply(ClientUpdate::Projects(vec![doomed.clone(), kept.clone()]));
    shell.apply(ClientUpdate::Threads(vec![
        open.clone(),
        archived.clone(),
        other.clone(),
    ]));
    shell.model.select_thread(open.id.clone());
    shell.take_commands();
    let fixture = Fixture {
        doomed,
        kept,
        open,
        archived,
        other,
    };
    (shell, fixture)
}

fn harness(shell: Shell) -> Harness<'static, Shell> {
    Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .build_ui_state(|ui, shell| shell.ui(ui), shell)
}

fn open_dialog(harness: &mut Harness<'_, Shell>, title: &str) {
    harness.get_by_role_and_label(Role::Button, title).hover();
    harness.run();
    harness
        .get_by_label(&format!("Delete project {title}"))
        .click();
    harness.run();
    harness.get_by_label("Delete this project?");
}

fn confirm(harness: &mut Harness<'_, Shell>) {
    harness
        .get_by_role_and_label(Role::Button, "Delete project")
        .click();
    harness.run();
}

fn confirm_disabled(harness: &Harness<'_, Shell>) -> bool {
    harness
        .get_by_role_and_label(Role::Button, "Delete project")
        .accesskit_node()
        .is_disabled()
}

fn deletes(harness: &mut Harness<'_, Shell>) -> Vec<ProjectId> {
    harness
        .state_mut()
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::DeleteProject { project_id } => Some(project_id),
            _ => None,
        })
        .collect()
}

#[test]
fn the_delete_button_sits_after_new_thread_and_only_on_hover() {
    let (shell, fixture) = fixture();
    let mut harness = harness(shell);
    harness.run();
    assert!(harness.query_by_label("Delete project Doomed").is_none());

    harness
        .get_by_role_and_label(Role::Button, "Doomed")
        .hover();
    harness.run();
    let compose = harness.get_by_label("New thread in Doomed").rect();
    let delete = harness.get_by_label("Delete project Doomed").rect();
    assert!(
        delete.min.x >= compose.max.x,
        "delete {delete:?} follows new thread {compose:?}"
    );
    assert!((delete.center().y - compose.center().y).abs() < 0.5);
    let row = harness.get_by_role_and_label(Role::Button, "Doomed").rect();
    assert!(delete.max.x <= row.max.x, "{delete:?} stays inside {row:?}");
    assert!(harness.query_by_label("Delete project Kept").is_none());

    harness.get_by_label("Delete project Doomed").click();
    harness.run();
    harness.get_by_label("Delete this project?");
    assert!(deletes(&mut harness).is_empty(), "opening only asks");
    assert_eq!(
        harness.state().model.project(&fixture.doomed.id),
        Some(&fixture.doomed)
    );
}

#[test]
fn the_dialog_names_what_goes_and_what_stays_and_cancel_keeps_everything() {
    let (shell, fixture) = fixture();
    let mut harness = harness(shell);
    open_dialog(&mut harness, "Doomed");
    harness.get_by_label_contains("“Doomed” and all 2 of its threads, archived ones included,");
    harness.get_by_label_contains(&format!(
        "Its worktree is removed, including uncommitted changes. Commits stay on branch meridian/{}",
        fixture.open.id
    ));
    harness.get_by_label("Files in /work/Doomed are not touched.");

    harness
        .get_by_role_and_label(Role::Button, "Cancel")
        .click();
    harness.run();
    assert!(harness.query_by_label("Delete this project?").is_none());
    assert!(deletes(&mut harness).is_empty());

    open_dialog(&mut harness, "Doomed");
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.query_by_label("Delete this project?").is_none());
    assert!(deletes(&mut harness).is_empty());
    assert_eq!(harness.state().model.threads.len(), 3);
}

#[test]
fn confirming_waits_for_the_server_then_removes_the_project_and_its_threads() {
    let (shell, fixture) = fixture();
    let mut harness = harness(shell);
    open_dialog(&mut harness, "Doomed");
    confirm(&mut harness);
    assert_eq!(deletes(&mut harness), vec![fixture.doomed.id.clone()]);

    let pending = harness.get_by_role_and_label(Role::Button, "Deleting…");
    assert!(pending.accesskit_node().is_disabled());
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Cancel")
            .accesskit_node()
            .is_disabled()
    );
    harness.key_press(egui::Key::Escape);
    harness.run();
    harness.get_by_label("Delete this project?");
    assert!(deletes(&mut harness).is_empty());

    harness
        .state_mut()
        .apply(ClientUpdate::ProjectDeleted(fixture.doomed.id.clone()));
    harness.state_mut().apply(ClientUpdate::Projects(vec![
        fixture.doomed.clone(),
        fixture.kept.clone(),
    ]));
    harness.state_mut().apply(ClientUpdate::Threads(vec![
        fixture.open.clone(),
        fixture.archived.clone(),
        fixture.other.clone(),
    ]));
    harness
        .state_mut()
        .apply(ClientUpdate::Events(vec![StoredEvent {
            sequence: 40,
            event: DomainEvent {
                id: EventId::new(),
                thread_id: fixture.open.id.clone(),
                run_id: None,
                occurred_at: now(),
                kind: DomainEventKind::ThreadUpdated {
                    thread: fixture.open.clone(),
                },
            },
        }]));
    harness.run();

    assert!(harness.query_by_label("Delete this project?").is_none());
    let model = &harness.state().model;
    assert_eq!(model.projects, vec![fixture.kept.clone()]);
    assert_eq!(model.threads, vec![fixture.other.clone()]);
    assert_eq!(model.selected_thread, None);
    assert!(model.thread.is_none());
    assert_eq!(model.selected_project.as_ref(), Some(&fixture.kept.id));
    assert!(model.errors.is_empty(), "{:?}", model.errors);
    assert!(harness.query_by_label("Open work").is_none());
    assert!(harness.query_by_label("Doomed").is_none());
    harness.get_by_role_and_label(Role::Button, "Kept");
}

#[test]
fn a_refusal_stays_in_the_dialog_and_the_user_can_retry() {
    let (shell, fixture) = fixture();
    let mut harness = harness(shell);
    open_dialog(&mut harness, "Doomed");
    confirm(&mut harness);
    deletes(&mut harness);

    harness
        .state_mut()
        .apply(ClientUpdate::ProjectDeletionFailed {
            project_id: fixture.doomed.id.clone(),
            message: "“Open work” keeps the project from being deleted: thread has an active run"
                .to_owned(),
        });
    harness.run();
    harness.get_by_label_contains("Couldn’t delete the project: “Open work” keeps the project");
    assert!(
        harness.state().model.errors.is_empty(),
        "the dialog shows the error instead of a toast"
    );
    assert_eq!(harness.state().model.projects.len(), 2);
    confirm(&mut harness);
    assert_eq!(deletes(&mut harness), vec![fixture.doomed.id.clone()]);

    harness.state_mut().apply(ClientUpdate::Disconnected);
    harness.run();
    harness.get_by_label_contains("Connection lost before the deletion was confirmed.");
    assert!(confirm_disabled(&harness));
    harness
        .get_by_role_and_label(Role::Button, "Cancel")
        .click();
    harness.run();
    assert!(harness.query_by_label("Delete this project?").is_none());
}

#[test]
fn a_working_thread_blocks_the_delete_and_says_which() {
    let (mut shell, fixture) = fixture();
    let run = Run {
        id: RunId::new(),
        thread_id: fixture.open.id.clone(),
        ordinal: 1,
        status: RunStatus::Running,
        trigger_message_id: None,
        root_node_id: None,
        created_at: now(),
        started_at: Some(now()),
        completed_at: None,
        error: None,
        metadata: Default::default(),
    };
    let update = |run: &Run| {
        ClientUpdate::Events(vec![StoredEvent {
            sequence: 30,
            event: DomainEvent {
                id: EventId::new(),
                thread_id: fixture.open.id.clone(),
                run_id: Some(run.id.clone()),
                occurred_at: now(),
                kind: DomainEventKind::RunUpdated { run: run.clone() },
            },
        }])
    };
    shell.apply(update(&run));
    let mut harness = harness(shell);
    open_dialog(&mut harness, "Doomed");
    harness.get_by_label("“Open work” is still working. Stop it before deleting the project.");
    assert!(confirm_disabled(&harness));
    confirm(&mut harness);
    assert!(deletes(&mut harness).is_empty());

    let mut done = run;
    done.status = RunStatus::Completed;
    done.completed_at = Some(now());
    harness.state_mut().apply(update(&done));
    harness.run();
    assert!(harness.query_by_label_contains("still working").is_none());
    confirm(&mut harness);
    assert_eq!(deletes(&mut harness), vec![fixture.doomed.id]);
}

#[test]
fn a_project_deleted_elsewhere_closes_the_dialog() {
    let (shell, fixture) = fixture();
    let mut harness = harness(shell);
    open_dialog(&mut harness, "Doomed");
    harness
        .state_mut()
        .apply(ClientUpdate::Projects(vec![fixture.kept.clone()]));
    harness.run();
    assert!(harness.query_by_label("Delete this project?").is_none());
    assert!(deletes(&mut harness).is_empty());
}
