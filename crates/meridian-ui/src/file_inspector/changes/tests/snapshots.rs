use super::{ROOT, edit, listed, snapshot, tool};
use crate::diff::DiffLineKind;
use crate::file_inspector::changes::collect::{CHECKPOINT, collect};
use meridian_core::domain::{CheckpointStatus, ThreadState, TurnItemStatus};
use meridian_core::ids::RunId;
use serde_json::json;
use std::path::Path;

#[test]
fn a_turn_snapshot_lists_files_no_tool_reported() {
    let run = RunId::new();
    let state = ThreadState {
        turn_items: vec![tool(
            &run,
            1,
            TurnItemStatus::Completed,
            json!({"kind": "execute", "command": "sed -i '' s/a/b/ src/a.rs", "cwd": "/w"}),
        )],
        checkpoints: vec![snapshot(
            &run,
            2,
            "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-a\n+b\n",
            &[("src/a.rs", 1, 1)],
        )],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    assert_eq!(listed(&turn), [("src/a.rs", 1, 1)]);
    assert!(turn.outside.is_empty());
    assert_eq!(turn.files["src/a.rs"][0].label, CHECKPOINT);
}

#[test]
fn a_snapshot_replaces_its_turns_tool_counts_and_turns_add_up() {
    let (first, second, third) = (RunId::new(), RunId::new(), RunId::new());
    let ten = "@@ -0,0 +1,10 @@\n+1\n+2\n+3\n+4\n+5\n+6\n+7\n+8\n+9\n+10\n";
    let state = ThreadState {
        turn_items: vec![
            tool(&first, 1, TurnItemStatus::Completed, edit("/w/c.rs", ten)),
            tool(
                &first,
                2,
                TurnItemStatus::Completed,
                edit("/w/c.rs", "@@ -3 +3 @@\n-3\n+three\n"),
            ),
            tool(
                &second,
                4,
                TurnItemStatus::Completed,
                edit("/w/c.rs", "@@ -1 +1 @@\n-1\n+one\n"),
            ),
        ],
        checkpoints: vec![
            snapshot(
                &first,
                3,
                "diff --git a/c.rs b/c.rs\nnew file mode 100644\n--- /dev/null\n+++ b/c.rs\n@@ -0,0 +1,10 @@\n+1\n+2\n+three\n+4\n+5\n+6\n+7\n+8\n+9\n+10\n",
                &[("c.rs", 10, 0)],
            ),
            snapshot(
                &third,
                6,
                "diff --git a/c.rs b/c.rs\n--- a/c.rs\n+++ b/c.rs\n@@ -10 +10 @@\n-10\n+ten\n",
                &[("c.rs", 1, 1)],
            ),
        ],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    assert_eq!(listed(&turn), [("c.rs", 12, 2)]);
    let revisions = &turn.files["c.rs"];
    assert_eq!(revisions.len(), 5);
    assert!(revisions.windows(2).all(|pair| pair[0].at <= pair[1].at));
    assert_eq!(revisions.last().unwrap().label, CHECKPOINT, "newest last");
}

#[test]
fn snapshot_files_beyond_the_kept_diff_are_still_listed() {
    let run = RunId::new();
    let state = ThreadState {
        checkpoints: vec![snapshot(
            &run,
            1,
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-a\n+b\n",
            &[("a.rs", 1, 1), ("big.lock", 4000, 3000), ("logo.png", 0, 0)],
        )],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    assert_eq!(
        listed(&turn),
        [("a.rs", 1, 1), ("big.lock", 4000, 3000), ("logo.png", 0, 0)]
    );
    assert_eq!(
        turn.files["big.lock"][0].rows[0].line.kind,
        DiffLineKind::Note
    );
}

#[test]
fn a_partly_kept_file_says_lines_are_missing() {
    let run = RunId::new();
    let state = ThreadState {
        checkpoints: vec![snapshot(
            &run,
            1,
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -0,0 +1,900 @@\n+a\n+b\n",
            &[("a.rs", 900, 0)],
        )],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    assert_eq!(listed(&turn), [("a.rs", 900, 0)]);
    let last = &turn.files["a.rs"][0].rows.last().unwrap().line;
    assert_eq!(last.kind, DiffLineKind::Note);
    assert!(last.text.contains("too long to keep"));
}

#[test]
fn edits_a_turn_undid_count_for_nothing_but_unseen_files_keep_theirs() {
    let run = RunId::new();
    let done = TurnItemStatus::Completed;
    let there = "@@ -1 +1 @@\n-a\n+b\n";
    let back = "@@ -1 +1 @@\n-b\n+a\n";
    let mut state = ThreadState {
        turn_items: vec![
            tool(&run, 1, done.clone(), edit("/w/undone.rs", there)),
            tool(&run, 2, done.clone(), edit("/w/undone.rs", back)),
            tool(&run, 3, done.clone(), edit("/w/.env", there)),
            tool(&run, 4, done, edit("/elsewhere/x.rs", there)),
        ],
        checkpoints: vec![snapshot(&run, 5, "", &[])],
        ..ThreadState::default()
    };
    let root = Some(Path::new(ROOT));
    assert_eq!(
        listed(&collect(&state, root)),
        [
            (".env", 1, 1),
            ("/elsewhere/x.rs", 1, 1),
            ("undone.rs", 0, 0)
        ]
    );
    state.checkpoints[0].status = CheckpointStatus::Failed;
    assert!(listed(&collect(&state, root)).contains(&("undone.rs", 2, 2)));
}

#[test]
fn files_in_another_worktree_are_listed_even_beside_a_failure() {
    let run = RunId::new();
    let mut partial = snapshot(
        &run,
        2,
        "diff --git a//worktree/a.rs b//worktree/a.rs\n--- a//worktree/a.rs\n+++ b//worktree/a.rs\n@@ -1 +1 @@\n-a\n+b\n",
        &[("/worktree/a.rs", 1, 1)],
    );
    partial.folders = vec!["/worktree".into()];
    partial.status = CheckpointStatus::Failed;
    let state = ThreadState {
        turn_items: vec![tool(
            &run,
            1,
            TurnItemStatus::Completed,
            edit("/worktree/a.rs", "@@ -1 +1 @@\n-a\n+b\n"),
        )],
        checkpoints: vec![partial],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    assert_eq!(listed(&turn), [("/worktree/a.rs", 1, 1)]);
    assert_eq!(turn.failed, 1);
}

#[test]
fn a_file_with_no_line_kept_says_lines_are_missing() {
    let run = RunId::new();
    let header = "diff --git a/one.txt b/one.txt\nnew file mode 100644\n--- /dev/null\n+++ b/one.txt\n@@ -0,0 +1 @@\n";
    let state = ThreadState {
        checkpoints: vec![snapshot(
            &run,
            1,
            header,
            &[("one.txt", 1, 0), ("x.bin", 0, 0)],
        )],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    let notes = |path: &str| {
        turn.files[path][0]
            .rows
            .iter()
            .filter(|row| row.line.kind == DiffLineKind::Note)
            .count()
    };
    assert_eq!((notes("one.txt"), notes("x.bin")), (1, 1));
}
