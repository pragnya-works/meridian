use super::{ROOT, at, edit, listed, snapshot, tool};
use crate::file_inspector::changes::collect::collect;
use meridian_core::domain::{
    Checkpoint, CheckpointStatus, Run, RunStatus, ThreadState, TurnItemStatus,
};
use meridian_core::ids::{RunId, ThreadId};
use meridian_core::revert::{FileRevert, RevertStatus};
use std::path::Path;

const ORIGINAL: &str = "/original";
const ONE_LINE: &str = "@@ -0,0 +1 @@\n+one\n";

fn run(id: &RunId, ordinal: u32, inherited: bool) -> Run {
    let mut run = Run {
        id: id.clone(),
        thread_id: ThreadId::new(),
        ordinal,
        status: RunStatus::Completed,
        trigger_message_id: None,
        root_node_id: None,
        created_at: at(ordinal),
        started_at: Some(at(ordinal)),
        completed_at: Some(at(ordinal)),
        error: None,
        metadata: Default::default(),
    };
    if inherited {
        run.metadata.insert(Run::INHERITED.into(), true.into());
    }
    run
}

fn reported(run: &RunId, minute: u32, folder: &str, path: &str) -> meridian_core::domain::TurnItem {
    let payload = edit(&format!("{folder}/{path}"), ONE_LINE);
    tool(run, minute, TurnItemStatus::Completed, payload)
}

fn recorded(run: &RunId, minute: u32, folder: &str, paths: &[&str]) -> Checkpoint {
    let patch = paths
        .iter()
        .map(|path| {
            format!("diff --git a/{path} b/{path}\n--- /dev/null\n+++ b/{path}\n{ONE_LINE}")
        })
        .collect::<String>();
    let files = paths.iter().map(|path| (*path, 1, 0)).collect::<Vec<_>>();
    let mut checkpoint = snapshot(run, minute, &patch, &files);
    checkpoint.workspace = Some(folder.into());
    checkpoint
}

#[test]
fn a_branch_lists_what_it_inherited_even_where_no_snapshot_kept_it() {
    let (first, second, third) = (RunId::new(), RunId::new(), RunId::new());
    let mut failed = recorded(&second, 4, ORIGINAL, &[]);
    failed.status = CheckpointStatus::Failed;
    failed.diff = None;
    let state = ThreadState {
        runs: vec![
            run(&first, 1, true),
            run(&second, 2, true),
            run(&third, 3, true),
        ],
        turn_items: vec![
            reported(&first, 1, ORIGINAL, "kept.rs"),
            reported(&second, 3, ORIGINAL, "lost.rs"),
            reported(&third, 5, ORIGINAL, "never_recorded.rs"),
        ],
        checkpoints: vec![recorded(&first, 2, ORIGINAL, &["kept.rs"]), failed],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    let names = turn.files.keys().collect::<Vec<_>>();
    assert_eq!(names, ["kept.rs", "lost.rs", "never_recorded.rs"]);
    assert_eq!(turn.failed, 1);
}

#[test]
fn a_branch_is_warned_about_inherited_commands_that_left_the_originals_folder() {
    let old = RunId::new();
    let ran = |minute, folder: &str| {
        let payload = serde_json::json!({"kind": "execute", "cwd": folder});
        tool(&old, minute, TurnItemStatus::Completed, payload)
    };
    let mut state = ThreadState {
        runs: vec![run(&old, 1, true)],
        turn_items: vec![
            ran(1, "/original/crates"),
            ran(2, "relative"),
            ran(3, "/elsewhere"),
        ],
        checkpoints: vec![recorded(&old, 4, ORIGINAL, &[])],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    assert_eq!(turn.outside, ["/elsewhere"]);

    state.checkpoints.clear();
    let turn = collect(&state, Some(Path::new(ROOT)));
    assert!(turn.outside.is_empty(), "{:?}", turn.outside);
}

#[test]
fn a_turn_of_the_branch_is_read_against_the_branch_folder() {
    let (old, new) = (RunId::new(), RunId::new());
    let state = ThreadState {
        runs: vec![run(&old, 1, true), run(&new, 2, false)],
        turn_items: vec![reported(&new, 3, ORIGINAL, "a.rs")],
        checkpoints: vec![recorded(&old, 2, ORIGINAL, &[])],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    assert_eq!(listed(&turn), [("/original/a.rs", 1, 0)]);
}

fn revert(mut checkpoint: Checkpoint, status: RevertStatus, asked: u32) -> Checkpoint {
    checkpoint.revert = Some(FileRevert {
        status,
        plan: "plan".into(),
        repositories: vec![],
        files: vec![],
        kept: vec![],
        error: None,
        requested_at: at(asked),
        updated_at: at(asked),
    });
    checkpoint
}

#[test]
fn each_file_says_who_can_undo_its_revert() {
    let (old, new) = (RunId::new(), RunId::new());
    let undo_here = "Undo on the turn’s card puts them back.";
    let elsewhere = "They were reverted in the original thread.";
    let state = ThreadState {
        runs: vec![run(&old, 1, true), run(&new, 2, false)],
        checkpoints: vec![
            revert(
                recorded(&old, 2, ORIGINAL, &["theirs.rs", "both.rs"]),
                RevertStatus::Reverted,
                3,
            ),
            revert(
                recorded(&new, 4, ROOT, &["mine.rs", "both.rs"]),
                RevertStatus::Reverted,
                5,
            ),
        ],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    let hint = |path: &str| turn.taken_back[path].undo_hint();
    assert_eq!(hint("theirs.rs"), elsewhere);
    assert_eq!(hint("mine.rs"), undo_here);
    assert!(hint("both.rs").starts_with("Some were reverted in the original"));
    assert_eq!(turn.all_taken_back().undo_hint(), hint("both.rs"));
    assert!(turn.files.is_empty());
}

#[test]
fn a_revert_still_running_in_the_branch_does_not_change_the_hint() {
    let (old, new) = (RunId::new(), RunId::new());
    let state = ThreadState {
        runs: vec![run(&old, 1, true), run(&new, 2, false)],
        checkpoints: vec![
            revert(
                recorded(&old, 2, ORIGINAL, &["theirs.rs"]),
                RevertStatus::Reverted,
                3,
            ),
            revert(
                recorded(&new, 4, ROOT, &["mine.rs"]),
                RevertStatus::Reverting,
                5,
            ),
        ],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    let elsewhere = "They were reverted in the original thread.";
    assert_eq!(turn.all_taken_back().undo_hint(), elsewhere);
    assert_eq!(listed(&turn), [("mine.rs", 1, 0)]);
}
