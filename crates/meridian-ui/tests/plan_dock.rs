use chrono::{DateTime, TimeZone, Utc};
use egui::accesskit::Role;
use egui::epaint::Shape;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{
    InteractionMode, ModelSelection, Project, Run, RunStatus, RuntimeMode, Thread, ThreadState,
    TurnItem, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{EventId, ProjectId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{DomainEvent, DomainEventKind};
use meridian_provider::{ProviderCapabilities, ProviderDescriptor};
use meridian_ui::client::ClientUpdate;
use meridian_ui::shell::Shell;
use serde_json::{Value, json};

fn now() -> DateTime<Utc> {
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

fn thread(project_id: &ProjectId) -> Thread {
    Thread {
        id: ThreadId::new(),
        project_id: project_id.clone(),
        title: "Pinned plan".to_owned(),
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
        created_at: now(),
        updated_at: now(),
        archived_at: None,
        queue_paused: false,
        settled_at: None,
        context_usage: None,
    }
}

fn provider() -> ProviderDescriptor {
    ProviderDescriptor {
        instance_id: "replay".to_owned(),
        display_name: "Replay (offline)".to_owned(),
        driver: "replay".to_owned(),
        capabilities: ProviderCapabilities::default(),
    }
}

fn run(thread: &Thread, status: RunStatus) -> Run {
    Run {
        id: RunId::new(),
        thread_id: thread.id.clone(),
        ordinal: 1,
        status,
        trigger_message_id: None,
        root_node_id: None,
        created_at: now(),
        started_at: Some(now()),
        completed_at: None,
        error: None,
        metadata: Default::default(),
    }
}

fn entries(statuses: &[&str]) -> Value {
    json!({
        "entries": statuses.iter().enumerate().map(|(index, status)| json!({
            "content": format!("Step {}", index + 1),
            "status": status,
        })).collect::<Vec<_>>()
    })
}

fn plan_item(thread: &Thread, run: &Run, statuses: &[&str]) -> TurnItem {
    TurnItem {
        id: TurnItemId::new(),
        thread_id: thread.id.clone(),
        run_id: Some(run.id.clone()),
        ordinal: 1,
        kind: TurnItemKind::Plan,
        status: TurnItemStatus::Streaming,
        title: None,
        text: None,
        payload: Some(entries(statuses)),
        created_at: now(),
        updated_at: now(),
    }
}

fn shell_with_plan(statuses: &[&str], status: RunStatus) -> Shell {
    let project = project();
    let thread = thread(&project.id);
    let run = run(&thread, status);
    let plan = plan_item(&thread, &run, statuses);
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    shell.apply(ClientUpdate::Projects(vec![project]));
    shell.apply(ClientUpdate::Threads(vec![thread.clone()]));
    shell.apply(ClientUpdate::Providers(vec![provider()]));
    shell.model.select_thread(thread.id.clone());
    shell.apply(ClientUpdate::ThreadState {
        load_id: 1,
        thread_id: thread.id.clone(),
        state: Box::new(ThreadState {
            thread: Some(thread),
            runs: vec![run],
            turn_items: vec![plan],
            ..ThreadState::default()
        }),
    });
    shell.take_commands();
    shell
}

fn harness(shell: Shell) -> Harness<'static, Shell> {
    Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, shell| shell.ui(ui), shell)
}

fn painted_accent_arc(harness: &Harness<'_, Shell>) -> bool {
    harness.output().shapes.iter().any(|clipped| {
        matches!(&clipped.shape, Shape::Path(path)
            if path.stroke.color == egui::epaint::ColorMode::Solid(meridian_ui::theme::accent()))
    })
}

fn accent_arc_points(harness: &Harness<'_, Shell>) -> Vec<egui::Pos2> {
    harness
        .output()
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Path(path)
                if path.stroke.color
                    == egui::epaint::ColorMode::Solid(meridian_ui::theme::accent()) =>
            {
                Some(path.points.clone())
            }
            _ => None,
        })
        .unwrap_or_default()
}

fn update_plan(harness: &mut Harness<'_, Shell>, update: impl FnOnce(&mut TurnItem)) {
    let mut item = harness.state().model.thread.as_ref().unwrap().turn_items[0].clone();
    update(&mut item);
    harness
        .state_mut()
        .apply(ClientUpdate::Events(vec![meridian_store::StoredEvent {
            sequence: 1,
            event: DomainEvent {
                id: EventId::new(),
                thread_id: item.thread_id.clone(),
                run_id: item.run_id.clone(),
                occurred_at: now(),
                kind: DomainEventKind::TurnItemUpdated { item },
            },
        }]));
}

fn set_statuses(harness: &mut Harness<'_, Shell>, statuses: &[&str]) {
    update_plan(harness, |item| item.payload = Some(entries(statuses)));
}

#[test]
fn the_active_plan_is_pinned_above_the_composer_with_a_live_spinner() {
    let shell = shell_with_plan(
        &[
            "completed",
            "completed",
            "in_progress",
            "pending",
            "pending",
        ],
        RunStatus::Running,
    );
    let mut harness = harness(shell);
    harness.run_steps(4);

    let header =
        harness.get_by_role_and_label(Role::Button, "Collapse plan details, 2 of 5 complete");
    let input = harness.get_by_role(Role::MultilineTextInput);
    assert!(header.rect().bottom() < input.rect().top());
    harness.get_by_role_and_label(Role::ProgressIndicator, "2 of 5 plan steps complete");
    for step in 1..=5 {
        assert_eq!(
            harness.query_all_by_label(&format!("Step {step}")).count(),
            1,
            "the pinned copy replaces the scrolling copy while live"
        );
    }
    assert!(painted_accent_arc(&harness));
}

#[test]
fn the_running_spinner_advances_with_time() {
    let shell = shell_with_plan(&["completed", "in_progress", "pending"], RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    let before = accent_arc_points(&harness);
    harness.step();
    let after = accent_arc_points(&harness);
    assert!(!before.is_empty());
    assert_ne!(before, after, "the loader arc rotates while work is live");
}

#[test]
fn the_plan_count_and_current_step_follow_provider_updates() {
    let shell = shell_with_plan(
        &["completed", "in_progress", "pending", "pending", "pending"],
        RunStatus::Running,
    );
    let mut harness = harness(shell);
    harness.run_steps(4);
    harness.get_by_role_and_label(Role::Button, "Collapse plan details, 1 of 5 complete");

    set_statuses(
        &mut harness,
        &[
            "completed",
            "completed",
            "completed",
            "in_progress",
            "pending",
        ],
    );
    harness.run_steps(4);
    harness.get_by_role_and_label(Role::Button, "Collapse plan details, 3 of 5 complete");
    harness.get_by_role_and_label(Role::ProgressIndicator, "3 of 5 plan steps complete");
    assert!(painted_accent_arc(&harness));
}

#[test]
fn the_header_collapses_to_a_single_row_and_expands_again() {
    let shell = shell_with_plan(&["completed", "in_progress", "pending"], RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    harness
        .get_by_role_and_label(Role::Button, "Collapse plan details, 1 of 3 complete")
        .click();
    for _ in 0..25 {
        harness.step();
    }

    harness.get_by_role_and_label(Role::Button, "Expand plan details, 1 of 3 complete");
    assert!(harness.query_by_label("Step 1").is_none());
    assert!(harness.query_by_label("Step 2").is_none());

    set_statuses(&mut harness, &["completed", "completed", "in_progress"]);
    harness.run_steps(4);
    harness.get_by_role_and_label(Role::Button, "Expand plan details, 2 of 3 complete");
    assert!(
        harness.query_by_label("Step 3").is_none(),
        "provider updates do not reopen a plan the user collapsed"
    );

    harness
        .get_by_role_and_label(Role::Button, "Expand plan details, 2 of 3 complete")
        .click();
    for _ in 0..25 {
        harness.step();
    }
    harness.get_by_label("Step 1");
    harness.get_by_label("Step 2");
}

#[test]
fn completion_is_confirmed_briefly_then_the_dock_leaves_and_history_returns() {
    let shell = shell_with_plan(&["completed", "completed"], RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    harness.get_by_role_and_label(Role::Button, "Collapse plan details, 2 of 2 complete");
    assert_eq!(harness.query_all_by_label("Step 1").count(), 1);

    update_plan(&mut harness, |item| {
        item.updated_at = now() - chrono::TimeDelta::milliseconds(1_600);
    });
    harness.run_steps(4);
    assert!(harness.query_by_label_contains("plan details").is_none());
    assert_eq!(
        harness.query_all_by_label("Step 1").count(),
        1,
        "the completed plan remains in the scrolling transcript"
    );
}

#[test]
fn an_interrupted_incomplete_plan_does_not_stay_pinned() {
    let shell = shell_with_plan(&["completed", "in_progress"], RunStatus::Interrupted);
    let mut harness = harness(shell);
    harness.run_steps(4);
    assert!(harness.query_by_label_contains("plan details").is_none());
    harness.get_by_label("Step 1");
}

#[test]
fn long_plans_are_bounded_and_never_show_a_scrollbar() {
    fn composer_distance(steps: usize) -> f32 {
        let mut statuses = vec!["completed", "in_progress"];
        statuses.extend(std::iter::repeat_n("pending", steps - 2));
        let shell = shell_with_plan(&statuses, RunStatus::Running);
        let mut harness = harness(shell);
        harness.run_steps(4);
        let label = format!("Collapse plan details, 1 of {steps} complete");
        let header = harness.get_by_role_and_label(Role::Button, &label).rect();
        let input = harness.get_by_role(Role::MultilineTextInput).rect();
        input.top() - header.bottom()
    }

    let five = composer_distance(5);
    let ten = composer_distance(10);
    assert!(
        (ten - five).abs() < 1.0,
        "ten steps take the same capped height as five: five={five}, ten={ten}"
    );

    let mut statuses = vec!["completed", "in_progress"];
    statuses.extend(std::iter::repeat_n("pending", 8));
    let shell = shell_with_plan(&statuses, RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    let bars = harness
        .query_all_by_role(Role::ScrollBar)
        .collect::<Vec<_>>();
    assert!(
        !bars.is_empty(),
        "the long plan should overflow its bounded list"
    );
    for bar in bars {
        let rect = bar.rect();
        assert!(
            rect.width() == 0.0 || rect.height() == 0.0,
            "scroll bar at {rect:?} takes space"
        );
    }
}

#[test]
fn no_plan_means_no_dock() {
    let project = project();
    let thread = thread(&project.id);
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    shell.apply(ClientUpdate::Projects(vec![project]));
    shell.apply(ClientUpdate::Threads(vec![thread.clone()]));
    shell.apply(ClientUpdate::Providers(vec![provider()]));
    shell.model.select_thread(thread.id.clone());
    shell.apply(ClientUpdate::ThreadState {
        load_id: 1,
        thread_id: thread.id.clone(),
        state: Box::new(ThreadState {
            thread: Some(thread),
            ..ThreadState::default()
        }),
    });
    let mut harness = harness(shell);
    harness.run_steps(4);
    assert!(harness.query_by_label_contains("plan details").is_none());
}
