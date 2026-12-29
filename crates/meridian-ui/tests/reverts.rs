#[path = "reverts/rewind.rs"]
mod rewind;
#[path = "reverts/server.rs"]
mod server;
mod support;

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{
    Checkpoint, CheckpointFile, CheckpointStatus, Run, RunStatus, TurnItem, TurnItemKind,
    TurnItemStatus,
};
use meridian_core::ids::{CheckpointId, RunId, ThreadId, TurnItemId};
use meridian_core::revert::{
    FileChange, FileRevert, KeptFile, KeptReason, PlannedFile, RevertPreview, RevertStatus,
    RevertWarning,
};
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;
use meridian_ui::theme::Motion;

type Window = Harness<'static, Shell>;

fn run(thread_id: &ThreadId, status: RunStatus) -> Run {
    Run {
        id: RunId::new(),
        thread_id: thread_id.clone(),
        ordinal: 1,
        status,
        trigger_message_id: None,
        root_node_id: None,
        created_at: support::now(),
        started_at: Some(support::now()),
        completed_at: None,
        error: None,
        metadata: Default::default(),
    }
}

fn revert(status: RevertStatus) -> FileRevert {
    FileRevert {
        status,
        plan: "plan".into(),
        repositories: vec![],
        files: vec!["a.txt".into()],
        kept: vec![],
        error: None,
        requested_at: support::now(),
        updated_at: support::now(),
    }
}

fn window(turns: Vec<Option<FileRevert>>) -> Window {
    sized(turns, egui::vec2(1280.0, 820.0))
}

fn sized(turns: Vec<Option<FileRevert>>, size: egui::Vec2) -> Window {
    let (shell, _, thread) = support::shell_with_thread("Files");
    let mut shell = shell.with_motion(Motion::Reduced);
    let state = shell.model.thread.as_mut().unwrap();
    state.turn_items.push(TurnItem {
        id: TurnItemId::new(),
        thread_id: thread.id.clone(),
        run_id: None,
        parent_item_id: None,
        ordinal: 1,
        kind: TurnItemKind::UserMessage,
        status: TurnItemStatus::Completed,
        title: None,
        text: Some("Change the files".into()),
        payload: None,
        created_at: support::now(),
        updated_at: support::now(),
    });
    for (index, revert) in turns.into_iter().enumerate() {
        state.checkpoints.push(Checkpoint {
            id: CheckpointId::new(),
            thread_id: thread.id.clone(),
            run_id: RunId::new(),
            ordinal: index as u32 + 1,
            status: CheckpointStatus::Completed,
            commit_id: Some("after".into()),
            parent_commit_id: Some("before".into()),
            files: vec![CheckpointFile {
                path: "a.txt".into(),
                added_lines: 1,
                removed_lines: 1,
            }],
            diff: None,
            error: None,
            folders: vec![],
            repositories: vec![],
            workspace: None,
            revert,
            created_at: support::now() - chrono::TimeDelta::minutes(5),
        });
    }
    let mut window = Harness::builder()
        .with_size(size)
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), shell);
    window.run_steps(6);
    window.state_mut().take_commands();
    window
}

fn click(window: &mut Window, label: &str) {
    window.get_by_role_and_label(Role::Button, label).click();
    window.run_steps(4);
}

fn disabled(window: &Window, label: &str) -> bool {
    let button = window.get_by_role_and_label(Role::Button, label);
    button.accesskit_node().is_disabled()
}

fn has_button(window: &Window, label: &str) -> bool {
    window
        .query_by_role_and_label(Role::Button, label)
        .is_some()
}

fn checkpoint_id(window: &Window, index: usize) -> CheckpointId {
    let state = window.state().model.thread.as_ref().unwrap();
    state.checkpoints[index].id.clone()
}

fn preview(paths: &[(&str, FileChange, bool)]) -> RevertPreview {
    RevertPreview {
        plan: "the plan".into(),
        turns: 1,
        files: paths
            .iter()
            .map(|(path, change, edited)| PlannedFile {
                path: (*path).into(),
                change: *change,
                edited: *edited,
            })
            .collect(),
        kept: vec![],
        unrecorded_turns: 0,
        warnings: vec![],
    }
}

fn answer(window: &mut Window, result: Result<RevertPreview, String>) {
    let checkpoint_id = checkpoint_id(window, 0);
    window.state_mut().apply(ClientUpdate::RevertPreview {
        checkpoint_id,
        result: result.map(Box::new),
    });
    window.run_steps(4);
}

fn reviewing(preview: RevertPreview) -> Window {
    let mut window = window(vec![None]);
    click(&mut window, "Revert");
    window.state_mut().take_commands();
    answer(&mut window, Ok(preview));
    window
}

#[test]
fn a_revert_is_reviewed_before_it_is_sent() {
    let mut window = window(vec![None]);
    click(&mut window, "Revert");
    let id = checkpoint_id(&window, 0);
    let commands = window.state_mut().take_commands();
    assert!(
        matches!(&commands[..], [ClientCommand::PreviewRevert { checkpoint_id, .. }] if *checkpoint_id == id),
        "{commands:?}"
    );
    window.get_by_label("Comparing files…");
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
    assert!(
        window.state_mut().take_commands().is_empty(),
        "nothing to confirm yet"
    );

    window.state_mut().apply(ClientUpdate::RevertPreview {
        checkpoint_id: CheckpointId::new(),
        result: Err("for someone else".into()),
    });
    window.run_steps(4);
    window.get_by_label("Comparing files…");

    let mut plan = preview(&[
        ("src/a.txt", FileChange::Restore, true),
        ("b.txt", FileChange::Recreate, false),
        ("c.txt", FileChange::Delete, false),
    ]);
    plan.turns = 3;
    plan.unrecorded_turns = 1;
    plan.kept.push(KeptFile {
        path: "big.bin".into(),
        reason: KeptReason::ContentNotRecorded,
    });
    answer(&mut window, Ok(plan));
    window.get_by_label("src/a.txt, Restore, Edited since");
    window.get_by_label("b.txt, Bring back");
    window.get_by_label("c.txt, Delete");
    window.get_by_label("big.bin, Contents not recorded");
    window.get_by_label_contains("this turn and the 2 after it");
    window.get_by_label_contains("1 file was also edited outside these turns");
    window.get_by_label_contains("The changes from 1 turn were not recorded");

    click(&mut window, "Revert 3 files");
    let commands = window.state_mut().take_commands();
    assert!(
        matches!(&commands[..], [ClientCommand::RevertFiles { checkpoint_id, plan, .. }]
            if *checkpoint_id == id && plan == "the plan"),
        "{commands:?}"
    );
    assert!(disabled(&window, "Reverting…") && disabled(&window, "Cancel"));
    window.key_press(egui::Key::Enter);
    window.key_press(egui::Key::Escape);
    window.run_steps(4);
    assert!(window.state_mut().take_commands().is_empty());
    window.get_by_label("Revert file changes?");

    window.state_mut().apply(ClientUpdate::RevertRequested {
        checkpoint_id: id,
        result: Ok(()),
    });
    window.run_steps(4);
    assert!(window.query_by_label("Revert file changes?").is_none());
}

#[test]
fn the_review_is_confirmed_with_return_and_left_with_escape() {
    let one = || preview(&[("a.txt", FileChange::Restore, false)]);
    let mut window = reviewing(one());
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
    let commands = window.state_mut().take_commands();
    assert!(matches!(&commands[..], [ClientCommand::RevertFiles { .. }]));

    let mut window = reviewing(one());
    window.key_press(egui::Key::Escape);
    window.run_steps(4);
    assert!(window.query_by_label("Revert file changes?").is_none());
    assert!(window.state_mut().take_commands().is_empty());
}

#[test]
fn a_refusal_stays_in_the_dialog_and_can_be_tried_again() {
    let mut window = window(vec![None]);
    click(&mut window, "Revert");
    window.state_mut().take_commands();
    answer(&mut window, Err("Another agent is working".into()));
    window.get_by_label("Another agent is working");
    click(&mut window, "Try again");
    let commands = window.state_mut().take_commands();
    assert!(matches!(
        &commands[..],
        [ClientCommand::PreviewRevert { .. }]
    ));
    answer(
        &mut window,
        Ok(preview(&[("a.txt", FileChange::Restore, false)])),
    );
    click(&mut window, "Revert 1 file");
    window.state_mut().take_commands();
    let checkpoint_id = checkpoint_id(&window, 0);
    window.state_mut().apply(ClientUpdate::RevertRequested {
        checkpoint_id,
        result: Err("the agent is working".into()),
    });
    window.run_steps(4);
    window.get_by_label("the agent is working");
    assert!(!disabled(&window, "Revert 1 file"));
}

#[test]
fn a_lost_connection_never_leaves_the_dialog_waiting() {
    let mut loading = window(vec![None]);
    click(&mut loading, "Revert");
    loading.state_mut().apply(ClientUpdate::Disconnected);
    loading.run_steps(4);
    assert!(disabled(&loading, "Try again"));
    loading.state_mut().apply(ClientUpdate::Connected);
    loading.run_steps(4);
    assert!(!disabled(&loading, "Try again"));

    let mut sent = reviewing(preview(&[("a.txt", FileChange::Restore, false)]));
    click(&mut sent, "Revert 1 file");
    sent.state_mut().apply(ClientUpdate::Disconnected);
    sent.run_steps(4);
    sent.get_by_label_contains("Connection lost before the revert was confirmed");
    assert!(!disabled(&sent, "Cancel"));
}

#[test]
fn unrecorded_turns_never_promise_a_complete_restore() {
    let mut plan = preview(&[]);
    plan.unrecorded_turns = 1;
    let window = reviewing(plan);
    window.get_by_label_contains("no recorded changes to put back");
    assert!(
        window
            .query_by_label_contains("already as they were")
            .is_none()
    );
}

#[test]
fn nothing_to_revert_offers_only_to_close() {
    let mut window = reviewing(preview(&[]));
    window.get_by_label_contains("already as they were");
    assert!(!has_button(&window, "Cancel"));
    click(&mut window, "Close");
    assert!(window.query_by_label("Revert file changes?").is_none());
}

#[test]
fn what_is_left_alone_and_why_is_said_and_the_buttons_stay_in_the_smallest_window() {
    let mut plan = preview(&[("a.txt", FileChange::Restore, true)]);
    plan.unrecorded_turns = 1;
    plan.warnings = vec![
        RevertWarning::CommitsStay,
        RevertWarning::Unchecked,
        RevertWarning::SharedFolder,
        RevertWarning::Interrupted,
    ];
    plan.kept = [
        ("moved.txt", KeptReason::HistoryChanged),
        (".env", KeptReason::PresentBefore),
    ]
    .map(|(path, reason)| KeptFile {
        path: path.into(),
        reason,
    })
    .to_vec();
    let mut window = sized(vec![None], egui::vec2(860.0, 560.0));
    click(&mut window, "Revert");
    answer(&mut window, Ok(plan));
    window.run_steps(4);
    window.get_by_label("moved.txt, Git state changed");
    window.get_by_label(".env, Was here before the turn");
    window.get_by_label_contains("Meridian will leave the affected files alone");
    window.get_by_label_contains("Commits made since this turn started");
    window.get_by_label_contains("recorded before Meridian tracked branches");
    window.get_by_label_contains("Another thread worked in this folder");
    window.get_by_label_contains("Meridian closed during a turn");
    let title = window.get_by_label("Revert file changes?").rect();
    let button = window.get_by_role_and_label(Role::Button, "Revert 1 file");
    assert!(title.top() >= 0.0, "{title:?}");
    assert!(button.rect().bottom() <= 560.0, "{:?}", button.rect());
}

#[test]
fn a_review_with_nothing_safe_to_put_back_offers_no_revert() {
    let mut plan = preview(&[]);
    plan.kept = vec![KeptFile {
        path: "moved.txt".into(),
        reason: KeptReason::HistoryChanged,
    }];
    let window = reviewing(plan);
    window.get_by_label("None of these files can be put back.");
    assert!(window.query_by_label_contains("Revert 0").is_none());
    assert!(!window.query_all_by_role(Role::Button).any(|node| {
        node.accesskit_node()
            .label()
            .is_some_and(|text| text.starts_with("Revert "))
    }));
    window.get_by_role_and_label(Role::Button, "Close");
}

#[test]
fn a_huge_review_fits_the_smallest_window_and_scrolls() {
    let paths = (0..5000)
        .map(|n| format!("some/folder/file_{n:04}.txt"))
        .collect::<Vec<_>>();
    let paths = paths
        .iter()
        .map(|path| (path.as_str(), FileChange::Restore, true))
        .collect::<Vec<_>>();
    let mut plan = preview(&paths);
    plan.unrecorded_turns = 2;
    plan.kept = (0..50)
        .map(|n| KeptFile {
            path: format!("kept_{n}"),
            reason: KeptReason::ChangedSince,
        })
        .collect();
    let mut window = sized(vec![None], egui::vec2(860.0, 560.0));
    click(&mut window, "Revert");
    answer(&mut window, Ok(plan));
    window.run_steps(4);
    let title = window.get_by_label("Revert file changes?").rect();
    let button = window.get_by_role_and_label(Role::Button, "Revert 5000 files");
    assert!(title.top() >= 0.0 && button.rect().bottom() <= 560.0);
    let drawn = window
        .query_all_by_label_contains("some/folder/file_")
        .count();
    assert!((2..20).contains(&drawn), "only rows in view, got {drawn}");
    let first = window
        .get_by_label("some/folder/file_0000.txt, Restore, Edited since")
        .rect();
    window.hover_at(first.center());
    window.run_steps(2);
    window.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -640.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    window.run_steps(40);
    assert!(
        window
            .query_by_label("some/folder/file_0000.txt, Restore, Edited since")
            .is_none(),
        "the list scrolls"
    );
}

#[test]
fn a_reverted_card_offers_undo_and_covers_the_turns_after_it() {
    let mut window = window(vec![Some(revert(RevertStatus::Reverted)), None]);
    assert!(!has_button(&window, "Revert"));
    assert_eq!(window.query_all_by_label("Reverted").count(), 2);
    let id = checkpoint_id(&window, 0);
    click(&mut window, "Undo");
    let commands = window.state_mut().take_commands();
    assert!(
        matches!(&commands[..], [ClientCommand::UndoRevert { checkpoint_id, .. }] if *checkpoint_id == id),
        "{commands:?}"
    );
}

#[test]
fn cards_wait_while_files_are_written_or_an_agent_works() {
    for (status, text) in [
        (RevertStatus::Reverting, "Reverting…"),
        (RevertStatus::Undoing, "Undoing…"),
    ] {
        let window = window(vec![None, Some(revert(status))]);
        window.get_by_label(text);
        assert!(disabled(&window, "Revert"), "{text}");
        assert!(!has_button(&window, "Undo"));
    }
    let mut working = window(vec![None]);
    let state = working.state_mut().model.thread.as_mut().unwrap();
    let thread_id = state.thread.as_ref().unwrap().id.clone();
    state.runs.push(run(&thread_id, RunStatus::Running));
    working.run_steps(4);
    assert!(disabled(&working, "Revert"));

    let mut archived = window(vec![None]);
    let state = archived.state_mut().model.thread.as_mut().unwrap();
    state.thread.as_mut().unwrap().archived_at = Some(support::now());
    archived.run_steps(4);
    assert!(!has_button(&archived, "Revert"));
}

#[test]
fn a_closed_card_still_says_what_went_wrong() {
    let mut failed = revert(RevertStatus::Failed);
    failed.error = Some("Review it again.".into());
    let failed = window(vec![Some(failed)]);
    failed.get_by_label("Couldn’t revert. Review it again.");
    assert!(!disabled(&failed, "Revert"));

    let mut stuck = revert(RevertStatus::Reverted);
    stuck.error = Some("The disk is full.".into());
    stuck.kept = (0..6)
        .map(|n| KeptFile {
            path: format!("kept_{n}"),
            reason: KeptReason::ChangedSince,
        })
        .collect();
    let stuck = window(vec![Some(stuck)]);
    stuck.get_by_label("Couldn’t undo the revert. The disk is full.");
    stuck.get_by_label("6 files were left as they are");
    stuck.get_by_label("kept_3");
    assert!(stuck.query_by_label("kept_4").is_none());
    stuck.get_by_label("and 2 more");
}

#[test]
fn the_dialog_leaves_with_its_thread() {
    let mut window = reviewing(preview(&[("a.txt", FileChange::Restore, false)]));
    let state = window.state_mut().model.thread.as_mut().unwrap();
    state.checkpoints.clear();
    window.run_steps(4);
    assert!(window.query_by_label("Revert file changes?").is_none());
}
