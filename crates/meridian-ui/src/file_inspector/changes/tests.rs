mod inherited;
mod reverts;
mod snapshots;

use super::collect::collect;
use super::{Revision, TurnChanges, file_link, workspace_label};
use crate::diff::{DiffLine, DiffLineKind};
use chrono::{DateTime, Utc};
use meridian_core::domain::{
    Checkpoint, CheckpointFile, CheckpointStatus, ThreadState, TurnItem, TurnItemKind,
    TurnItemStatus,
};
use meridian_core::ids::{CheckpointId, RunId, ThreadId, TurnItemId};
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn file_links_parse_paths_and_lines() {
    let link = file_link("crates/src/main.rs#L12").unwrap();
    assert_eq!(link.path, "crates/src/main.rs");
    assert_eq!(link.line, Some(12));
    assert!(file_link("https://example.com/x.rs").is_none());
    assert!(file_link("#section").is_none());
    assert_eq!(file_link("notes.txt").unwrap().line, None);
}

#[test]
fn workspace_labels_are_relative_to_the_root() {
    let root = Path::new("/tmp/project");
    assert_eq!(
        workspace_label("/tmp/project/src/main.rs", Some(root)),
        "src/main.rs"
    );
    assert_eq!(workspace_label("src/main.rs", Some(root)), "src/main.rs");
    assert_eq!(
        workspace_label("/elsewhere/x.rs", Some(root)),
        "/elsewhere/x.rs"
    );
    assert_eq!(
        workspace_label("/tmp/project-snap/crop.png", Some(root)),
        "/tmp/project-snap/crop.png",
        "a sibling folder sharing the root's prefix is outside it"
    );
    assert_eq!(workspace_label("./src/main.rs", Some(root)), "src/main.rs");
    assert_eq!(
        workspace_label(
            "/tmp/project//src/./main.rs",
            Some(Path::new("/tmp/project/"))
        ),
        "src/main.rs"
    );
    assert_eq!(
        workspace_label("../outside.rs", Some(root)),
        "../outside.rs"
    );
    assert_eq!(
        workspace_label("file:///tmp/project/a.rs", Some(root)),
        "a.rs"
    );
}

const ROOT: &str = "/w";

fn at(minute: u32) -> DateTime<Utc> {
    use chrono::TimeZone;
    Utc.with_ymd_and_hms(2026, 1, 1, 12, minute, 0).unwrap()
}

fn tool(run: &RunId, minute: u32, status: TurnItemStatus, payload: Value) -> TurnItem {
    TurnItem {
        id: TurnItemId::new(),
        thread_id: ThreadId::new(),
        run_id: Some(run.clone()),
        parent_item_id: None,
        ordinal: minute,
        kind: TurnItemKind::ToolCall,
        status,
        title: None,
        text: None,
        payload: Some(payload),
        created_at: at(minute),
        updated_at: at(minute),
    }
}

fn snapshot(run: &RunId, minute: u32, diff: &str, files: &[(&str, u32, u32)]) -> Checkpoint {
    Checkpoint {
        id: CheckpointId::new(),
        thread_id: ThreadId::new(),
        run_id: run.clone(),
        ordinal: minute,
        status: CheckpointStatus::Completed,
        commit_id: None,
        parent_commit_id: None,
        files: files
            .iter()
            .map(|(path, added, removed)| CheckpointFile {
                path: (*path).to_owned(),
                added_lines: *added,
                removed_lines: *removed,
            })
            .collect(),
        diff: Some(diff.to_owned()),
        error: None,
        folders: vec![],
        repositories: vec![],
        workspace: None,
        revert: None,
        created_at: at(minute),
    }
}

fn edit(path: &str, diff: &str) -> Value {
    json!({"kind": "edit", "changes": [{"path": path, "kind": "update", "diff": diff}]})
}

fn listed(turn: &TurnChanges) -> Vec<(&str, usize, usize)> {
    assert!(turn.files.keys().eq(turn.totals.keys()));
    turn.totals
        .iter()
        .map(|(path, tally)| (path.as_str(), tally.added, tally.removed))
        .collect()
}

#[test]
fn declined_and_failed_edits_are_not_changes() {
    let run = RunId::new();
    let state = ThreadState {
        turn_items: vec![
            tool(
                &run,
                1,
                TurnItemStatus::Cancelled,
                edit("/w/declined.rs", "@@ -1 +1 @@\n-a\n+b\n"),
            ),
            tool(
                &run,
                2,
                TurnItemStatus::Failed,
                edit("/w/failed.rs", "@@ -1 +1 @@\n-a\n+b\n"),
            ),
            tool(
                &run,
                3,
                TurnItemStatus::Streaming,
                edit("/w/awaiting.rs", "@@ -1 +1 @@\n-a\n+b\n"),
            ),
        ],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    assert_eq!(listed(&turn), [("awaiting.rs", 1, 1)]);
}

#[test]
fn edits_reported_without_a_diff_list_their_locations() {
    let run = RunId::new();
    let write = json!({
        "kind": "edit", "name": "write", "status": "completed",
        "content": [{"type": "content", "content": {"type": "text", "text": "Created file successfully: /w/notes.md"}}],
        "locations": [{"path": "/w/notes.md"}],
        "rawInput": {"path": "/w/notes.md", "content": "# Notes\n"},
    });
    let state = ThreadState {
        turn_items: vec![
            tool(&run, 1, TurnItemStatus::Completed, write),
            tool(
                &run,
                2,
                TurnItemStatus::Completed,
                json!({"kind": "delete", "locations": [{"path": "/w/old.rs"}]}),
            ),
            tool(
                &run,
                3,
                TurnItemStatus::Completed,
                json!({"kind": "move", "locations": [{"path": "/w/a.rs"}, {"path": "/w/b.rs"}]}),
            ),
            tool(
                &run,
                4,
                TurnItemStatus::Completed,
                json!({"kind": "read", "locations": [{"path": "/w/read.rs"}]}),
            ),
        ],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    let paths = turn.files.keys().map(String::as_str).collect::<Vec<_>>();
    assert_eq!(paths, ["a.rs", "b.rs", "notes.md", "old.rs"]);
    let note = &turn.files["notes.md"][0].rows[0].line;
    assert_eq!(note.kind, DiffLineKind::Note);
    assert!(note.text.contains("without reporting"));
}

#[test]
fn folders_are_named_once_and_only_where_no_snapshot_reached() {
    let run = RunId::new();
    let command = |cwd: &str| {
        let payload = json!({"kind": "execute", "rawInput": {"command": "x", "workdir": cwd}});
        tool(&run, 1, TurnItemStatus::Completed, payload)
    };
    let mut covering = snapshot(&run, 5, "", &[]);
    covering.folders = vec!["/worktree".into()];
    let state = ThreadState {
        turn_items: [
            "/",
            "/elsewhere/",
            "/elsewhere",
            "/w/",
            "/worktree/src",
            "/worktrees",
        ]
        .map(command)
        .to_vec(),
        checkpoints: vec![covering],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    assert_eq!(turn.outside, ["/", "/elsewhere", "/worktrees"]);
}

#[cfg(target_os = "macos")]
#[test]
fn both_spellings_of_a_temporary_folder_are_one_file() {
    let label = |path, root| workspace_label(path, Some(Path::new(root)));
    assert_eq!(label("/private/tmp/w/a.rs", "/tmp/w"), "a.rs");
    assert_eq!(label("/private/tmp/x/a.rs", "/w"), "/tmp/x/a.rs");
    assert_eq!(label("/tmp/x/a.rs", "/w"), "/tmp/x/a.rs");
}

#[test]
fn the_list_says_what_it_cannot_see() {
    let run = RunId::new();
    let mut failed = snapshot(&run, 3, "", &[]);
    failed.status = CheckpointStatus::Failed;
    failed.error = Some("git add failed".into());
    let state = ThreadState {
        turn_items: vec![
            tool(
                &run,
                1,
                TurnItemStatus::Completed,
                json!({"kind": "execute", "cwd": "/srv/usage"}),
            ),
            tool(
                &run,
                2,
                TurnItemStatus::Failed,
                json!({"kind": "execute", "cwd": "/srv/usage/"}),
            ),
            tool(
                &run,
                4,
                TurnItemStatus::Completed,
                json!({"kind": "execute", "cwd": "/w/crates"}),
            ),
            tool(
                &run,
                5,
                TurnItemStatus::Completed,
                json!({"kind": "execute", "cwd": "relative"}),
            ),
            tool(
                &run,
                6,
                TurnItemStatus::Completed,
                json!({"kind": "read", "cwd": "/elsewhere"}),
            ),
        ],
        checkpoints: vec![failed],
        ..ThreadState::default()
    };
    let turn = collect(&state, Some(Path::new(ROOT)));
    assert_eq!(
        turn.outside.iter().map(String::as_str).collect::<Vec<_>>(),
        ["/srv/usage"]
    );
    assert_eq!(turn.failed, 1);
    assert!(turn.files.is_empty());
    assert!(collect(&state, None).outside.is_empty());
}

#[test]
fn hunk_starts_feed_line_numbers() {
    let mut revision = Revision::new("s".into(), "Tool call", Utc::now());
    revision.extend(vec![
        DiffLine {
            kind: DiffLineKind::Hunk,
            text: "@@ -5,3 +5,4 @@".into(),
        },
        DiffLine {
            kind: DiffLineKind::Context,
            text: "ctx".into(),
        },
        DiffLine {
            kind: DiffLineKind::Add,
            text: "added".into(),
        },
        DiffLine {
            kind: DiffLineKind::Remove,
            text: "removed".into(),
        },
    ]);
    assert_eq!(revision.rows[1].old, Some(5));
    assert_eq!(revision.rows[1].new, Some(5));
    assert_eq!(revision.rows[2].new, Some(6));
    assert_eq!(revision.rows[3].old, Some(6));
    assert_eq!(revision.tally.added, 1);
    assert_eq!(revision.tally.removed, 1);
}

#[test]
fn lines_that_only_moved_are_still_a_change() {
    let run = RunId::new();
    let moved = "@@ -1,3 +1,3 @@\n-a\n b\n+a\n c\n";
    let state = ThreadState {
        turn_items: vec![tool(
            &run,
            1,
            TurnItemStatus::Completed,
            edit("/w/.env", moved),
        )],
        checkpoints: vec![snapshot(&run, 2, "", &[])],
        ..ThreadState::default()
    };
    assert_eq!(
        listed(&collect(&state, Some(Path::new(ROOT)))),
        [(".env", 1, 1)]
    );
}
