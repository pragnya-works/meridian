use chrono::{DateTime, TimeZone, Utc};
use egui::accesskit::Role;
use egui::epaint::Shape;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{
    Project, Run, RunStatus, Thread, ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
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
    serde_json::from_value(json!({
        "id": ThreadId::new().as_str(),
        "project_id": project_id.as_str(),
        "title": "Pinned plan",
        "model_selection": {
            "provider_instance_id": "replay",
            "model": null,
            "options": {},
        },
        "runtime_mode": "auto",
        "interaction_mode": "default",
        "worktree_isolation": false,
        "queue_paused": false,
        "created_at": now().to_rfc3339(),
        "updated_at": now().to_rfc3339(),
    }))
    .unwrap()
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
        parent_item_id: None,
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
    harness.run_steps(30);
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

/// Where the dock and composer sit this frame, and how many step rows are
/// actually painted inside their clip.
struct Frame {
    header: Option<egui::Rect>,
    input: f32,
    rows: usize,
}

fn frame(harness: &Harness<'_, Shell>) -> Frame {
    let rows = harness
        .output()
        .shapes
        .iter()
        .filter(|clipped| {
            matches!(&clipped.shape, Shape::Text(text)
                if text.galley.job.text.starts_with("Step ")
                    && text.pos.y + text.galley.size().y / 2.0 < clipped.clip_rect.max.y)
        })
        .count();
    Frame {
        header: harness
            .query_by_label_contains("plan details")
            .map(|node| node.rect()),
        input: harness.get_by_role(Role::MultilineTextInput).rect().top(),
        rows,
    }
}

fn record(harness: &mut Harness<'_, Shell>, frames: usize) -> Vec<Frame> {
    (0..frames)
        .map(|_| {
            harness.step();
            frame(harness)
        })
        .collect()
}

/// The composer never jumps while the dock moves, the header travels one way
/// without stalls, and the list is never an empty box: once there is room for
/// a row, a row is painted in it.
fn assert_glides(frames: &[Frame], opening: bool) {
    let input = frames[0].input;
    for (index, pair) in frames.windows(2).enumerate() {
        let (before, after) = (&pair[0], &pair[1]);
        assert!(
            (after.input - input).abs() < 0.5,
            "frame {index}: composer moved from {input} to {}",
            after.input
        );
        let (Some(before_header), Some(after_header)) = (before.header, after.header) else {
            continue;
        };
        let step = after_header.top() - before_header.top();
        assert!(
            if opening { step <= 0.01 } else { step >= -0.01 },
            "frame {index}: header reversed by {step}"
        );
        assert!(step.abs() < 20.0, "frame {index}: header jumped by {step}");
        let room = after.input - after_header.bottom() - 30.0;
        if room > 30.0 {
            assert!(
                after.rows > 0,
                "frame {index}: {room}px of list without a row"
            );
        }
    }
}

#[test]
fn expanding_and_collapsing_glide_without_moving_the_composer() {
    let shell = shell_with_plan(&["in_progress", "pending", "pending"], RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    let open = frame(&harness).header.unwrap();

    harness.get_by_label_contains("plan details").click();
    let closing = record(&mut harness, 30);
    assert_glides(&closing, false);
    let closed = closing.last().unwrap();
    assert_eq!(closed.rows, 0);
    assert!(
        (closed.header.unwrap().height() - 38.0).abs() < 0.5,
        "the closed card is just its header"
    );

    harness.get_by_label_contains("plan details").click();
    let opening = record(&mut harness, 30);
    assert_glides(&opening, true);
    assert!(
        opening.iter().any(|frame| {
            let header = frame.header.unwrap();
            header.top() < closed.header.unwrap().top() - 5.0 && header.top() > open.top() + 5.0
        }),
        "the card passes through in-between heights"
    );
    let end = opening.last().unwrap();
    assert_eq!(end.rows, 3);
    assert!((end.header.unwrap().top() - open.top()).abs() < 0.5);
}

#[test]
fn the_closed_card_has_no_progress_track_along_its_bottom_edge() {
    let shell = shell_with_plan(&["completed", "in_progress", "pending"], RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    harness.get_by_label_contains("plan details").click();
    harness.run_steps(30);
    let header = frame(&harness).header.unwrap();
    let track = harness.get_by_role(Role::ProgressIndicator).rect();
    assert!(track.height() < 0.01, "track still takes {track:?}");
    let border = meridian_ui::theme::border();
    let strays = harness
        .output()
        .shapes
        .iter()
        .filter(|clipped| {
            let rect = clipped.shape.visual_bounding_rect();
            let hairline = rect.height() <= 3.0
                && rect.width() > header.width() / 2.0
                && (rect.top() - header.bottom()).abs() < 3.0;
            hairline
                && match &clipped.shape {
                    Shape::Rect(rect) => rect.fill == border,
                    Shape::Mesh(_) => true,
                    _ => false,
                }
        })
        .count();
    assert_eq!(strays, 0, "nothing is painted under the closed header");
}

#[test]
fn a_plan_that_arrives_glides_in_above_a_steady_composer() {
    let shell = shell_with_plan(&[], RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    let before = frame(&harness);
    assert!(before.header.is_none());

    set_statuses(&mut harness, &["in_progress", "pending"]);
    let arriving = record(&mut harness, 40);
    assert_glides(&arriving, true);
    let heights = arriving
        .iter()
        .filter_map(|frame| frame.header.map(|header| before.input - header.top()))
        .collect::<Vec<_>>();
    let settled = *heights.last().unwrap();
    assert!(
        heights
            .iter()
            .filter(|height| **height < settled - 2.0)
            .count()
            >= 6,
        "the dock rises over several frames instead of popping in: {heights:?}"
    );
    assert_eq!(arriving.last().unwrap().rows, 2);
}

fn end_run(harness: &mut Harness<'_, Shell>, status: RunStatus) {
    let state = harness.state().model.thread.as_ref().unwrap();
    let mut run = state.runs[0].clone();
    let mut item = state.turn_items[0].clone();
    run.status = status;
    item.status = TurnItemStatus::Completed;
    item.updated_at = now();
    let events = [
        DomainEventKind::RunUpdated { run: run.clone() },
        DomainEventKind::TurnItemUpdated { item },
    ]
    .into_iter()
    .enumerate()
    .map(|(index, kind)| meridian_store::StoredEvent {
        sequence: 2 + index as i64,
        event: DomainEvent {
            id: EventId::new(),
            thread_id: run.thread_id.clone(),
            run_id: Some(run.id.clone()),
            occurred_at: now(),
            kind,
        },
    })
    .collect();
    harness.state_mut().apply(ClientUpdate::Events(events));
}

#[test]
fn a_plan_whose_run_stops_glides_out_instead_of_vanishing() {
    let shell = shell_with_plan(&["completed", "in_progress", "pending"], RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    let open = frame(&harness).header.unwrap();

    end_run(&mut harness, RunStatus::Interrupted);
    let leaving = record(&mut harness, 40);
    assert_glides(&leaving, false);
    let sinking = leaving
        .iter()
        .filter_map(|frame| frame.header)
        .filter(|header| header.top() > open.top() + 2.0)
        .count();
    assert!(sinking >= 6, "the dock sinks over several frames");
    assert!(leaving.last().unwrap().header.is_none());
}

#[test]
fn ending_the_run_does_not_bring_a_finished_plan_back() {
    let shell = shell_with_plan(&["completed", "completed"], RunStatus::Running);
    let mut harness = harness(shell);
    update_plan(&mut harness, |item| {
        item.updated_at = now() - chrono::TimeDelta::milliseconds(1_600);
    });
    harness.run_steps(30);
    assert!(frame(&harness).header.is_none(), "the finished plan left");

    end_run(&mut harness, RunStatus::Completed);
    for frame in record(&mut harness, 30) {
        assert!(frame.header.is_none(), "the run's final stamp re-pinned it");
    }
}
