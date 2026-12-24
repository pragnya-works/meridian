//! Collects the file changes a thread made, from tool diffs and turn
//! checkpoints, and parses file references out of tool payloads and reply
//! links.

use crate::diff::{self, DiffLine, DiffLineKind, FileDiff};
use chrono::{DateTime, Utc};
use meridian_core::domain::{Checkpoint, CheckpointStatus, ThreadState, TurnItem, TurnItemStatus};
use meridian_core::ids::RunId;
use meridian_server::checkpoint::evidence::{command_folders, same_spelling};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// A file the timeline or a reply link asked the inspector to show.
pub struct FileSelection {
    pub path: String,
    pub line: Option<usize>,
    /// The revision to show in Changes mode: a turn item or checkpoint id.
    pub source: Option<String>,
}

impl FileSelection {
    pub fn file(path: &str, line: Option<usize>) -> Self {
        Self {
            path: path.into(),
            line,
            source: None,
        }
    }

    pub fn diff(path: &str, source: &str) -> Self {
        Self {
            path: path.into(),
            source: Some(source.into()),
            line: None,
        }
    }
}

/// Parses a reply link target like `src/main.rs` or `src/main.rs#L12` into a
/// file selection. Returns None for links that are not workspace files.
pub(crate) fn file_link(target: &str) -> Option<FileSelection> {
    if target.starts_with("http://")
        || target.starts_with("https://")
        || target.starts_with("mailto:")
        || target.is_empty()
    {
        return None;
    }
    let (path, line) = match target.split_once("#L") {
        Some((path, line)) => (path, line.parse::<usize>().ok()),
        None => (target, None),
    };
    let path = path.strip_prefix("file://").unwrap_or(path);
    if path.is_empty() || path.starts_with('#') {
        return None;
    }
    Some(FileSelection::file(path, line))
}

/// The files a tool call touched, with the line a read started at: read
/// locations first, else edited paths.
pub(crate) fn tool_paths(payload: &Value) -> Vec<(String, Option<usize>)> {
    let mut paths = Vec::new();
    for (path, line) in locations(payload) {
        paths.push((path.to_owned(), line));
    }
    if paths.is_empty() {
        for diff in diff::file_diffs(payload) {
            paths.push((diff.path, None));
        }
    }
    paths
}

/// ACP tool locations: the paths a tool call works on, with a line.
fn locations(payload: &Value) -> Vec<(&str, Option<usize>)> {
    let mut found = Vec::new();
    for location in payload
        .get("locations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(path) = location.get("path").and_then(Value::as_str) {
            let line = location
                .get("line")
                .and_then(Value::as_u64)
                .and_then(|line| usize::try_from(line).ok())
                .filter(|line| *line > 0);
            found.push((path, line));
        }
    }
    found
}

/// Displays a path relative to the workspace root when it is inside it.
/// Paths compare by component, so `/root//src/./a.rs` is `src/a.rs`.
pub(super) fn workspace_label(path: &str, root: Option<&Path>) -> String {
    let path = path.strip_prefix("file://").unwrap_or(path);
    // Component-wise, so `/tmp/app-data` is not inside a root of `/tmp/app`.
    let path = same_spelling(Path::new(path));
    let path = root
        .and_then(|root| path.strip_prefix(same_spelling(root)).ok())
        .unwrap_or(path);
    path.components()
        .filter(|part| *part != std::path::Component::CurDir)
        .collect::<std::path::PathBuf>()
        .to_string_lossy()
        .into_owned()
}

pub(super) struct Revision {
    pub source: String,
    pub label: &'static str,
    /// Replaces the ordinal and time in the revision's label, such as
    /// "vs origin/main" for a branch comparison.
    pub detail: Option<String>,
    pub at: DateTime<Utc>,
    /// The turn that made the change; None for a live Git diff.
    pub run: Option<RunId>,
    pub rows: Vec<PatchRow>,
    pub columns: usize,
    pub max_line: usize,
    pub tally: Tally,
}

pub(super) struct PatchRow {
    pub line: DiffLine,
    pub old: Option<usize>,
    pub new: Option<usize>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Tally {
    pub added: usize,
    pub removed: usize,
}

impl Revision {
    pub(super) fn new(source: String, label: &'static str, at: DateTime<Utc>) -> Self {
        Self {
            source,
            label,
            detail: None,
            at,
            run: None,
            rows: Vec::new(),
            columns: 0,
            max_line: 0,
            tally: Tally::default(),
        }
    }

    pub(super) fn extend(&mut self, lines: Vec<DiffLine>) {
        let mut old = None;
        let mut new = lines
            .iter()
            .all(|line| line.kind == DiffLineKind::Add)
            .then_some(1);
        for line in lines {
            let (old_line, new_line) = match line.kind {
                DiffLineKind::Hunk => {
                    (old, new) = hunk_start(&line.text).unwrap_or_default();
                    (None, None)
                }
                DiffLineKind::Note => (None, None),
                DiffLineKind::Context => (next(&mut old), next(&mut new)),
                DiffLineKind::Add => {
                    self.tally.added += 1;
                    (None, next(&mut new))
                }
                DiffLineKind::Remove => {
                    self.tally.removed += 1;
                    (next(&mut old), None)
                }
            };
            self.columns = self.columns.max(super::code::columns(&line.text));
            self.max_line = self.max_line.max(old_line.or(new_line).unwrap_or(0));
            self.max_line = self.max_line.max(new_line.unwrap_or(0));
            self.rows.push(PatchRow {
                line,
                old: old_line,
                new: new_line,
            });
        }
    }
}

fn next(number: &mut Option<usize>) -> Option<usize> {
    let current = (*number)?;
    *number = current.checked_add(1);
    Some(current)
}

fn hunk_start(text: &str) -> Option<(Option<usize>, Option<usize>)> {
    let mut parts = text.strip_prefix("@@ ")?.split_whitespace();
    let start = |part: &str, prefix| {
        let range = part.strip_prefix(prefix)?;
        let (line, count) = range.split_once(',').unwrap_or((range, "1"));
        (count.parse::<usize>().ok()? > 0)
            .then_some(())
            .and_then(|_| line_number(line))
    };
    let old = start(parts.next()?, '-');
    let new = start(parts.next()?, '+');
    (parts.next()? == "@@").then_some((old, new))
}

fn line_number(text: &str) -> Option<usize> {
    text.parse::<usize>().ok().filter(|line| *line > 0)
}

pub(super) type Changes = BTreeMap<String, Vec<Revision>>;

/// What the Turns list shows: the files, and why the list may be short.
#[derive(Default)]
pub(super) struct TurnChanges {
    pub files: Changes,
    /// Each file's session total, worked out once for every repaint.
    pub totals: BTreeMap<String, Tally>,
    /// Folders outside the thread's workspace where the agent ran commands
    /// and the turn's snapshot did not reach, so files changed there show only
    /// when the agent reports them.
    pub outside: Vec<String>,
    /// Turns whose snapshot failed, so files they changed may be missing.
    pub failed: usize,
    /// Turns whose snapshot succeeded, whether or not it found changes.
    snapshotted: HashSet<RunId>,
}

/// The session total for one file. A turn's snapshot is what the turn did to
/// the file on disk, so it replaces the turn's tool-call revisions instead
/// of adding to them; turns without a snapshot count their tool calls.
fn session_tally(revisions: &[Revision], snapshotted: &HashSet<RunId>) -> Tally {
    let counted = |revision: &Revision| {
        let Some(run) = revision
            .run
            .as_ref()
            .filter(|_| revision.label == TOOL_CALL)
        else {
            return true;
        };
        let turn = revisions
            .iter()
            .filter(|other| other.run.as_ref() == Some(run));
        if turn.clone().any(|other| other.label == CHECKPOINT) {
            return false;
        }
        // A snapshot without this file means it ended as it began, or that
        // snapshots leave it out, as they do ignored files and files outside
        // the folder. Only edits that undo each other were the first.
        !(snapshotted.contains(run) && undone(turn))
    };
    revisions.iter().filter(|revision| counted(revision)).fold(
        Tally::default(),
        |total, revision| Tally {
            added: total.added + revision.tally.added,
            removed: total.removed + revision.tally.removed,
        },
    )
}

/// A run of changed lines, with where it starts on each side.
#[derive(Default)]
struct Change<'a> {
    old_at: Option<usize>,
    new_at: Option<usize>,
    removed: Vec<&'a str>,
    added: Vec<&'a str>,
}

impl Change<'_> {
    /// Whether `next` puts back what this took out, where this left it. Lines
    /// that merely moved are not a reverse.
    fn is_reversed_by(&self, next: &Change<'_>) -> bool {
        self.added == next.removed
            && self.removed == next.added
            && (self.added.is_empty() || self.new_at == next.old_at)
            && (self.removed.is_empty() || self.old_at == next.new_at)
    }
}

fn changes(revision: &Revision) -> Vec<Change<'_>> {
    let mut found: Vec<Change<'_>> = Vec::new();
    let mut open: Option<Change<'_>> = None;
    for row in &revision.rows {
        let added = match row.line.kind {
            DiffLineKind::Add => true,
            DiffLineKind::Remove => false,
            DiffLineKind::Context | DiffLineKind::Hunk => {
                found.extend(open.take());
                continue;
            }
            DiffLineKind::Note => continue,
        };
        let change = open.get_or_insert_default();
        if added {
            change.new_at = change.new_at.or(row.new);
            change.added.push(&row.line.text);
        } else {
            change.old_at = change.old_at.or(row.old);
            change.removed.push(&row.line.text);
        }
    }
    found.extend(open);
    found
}

/// Whether the edits cancel out: taken newest first, each one reverses the one
/// before it. Anything less certain keeps its counts.
fn undone<'a>(revisions: impl Iterator<Item = &'a Revision>) -> bool {
    let mut standing: Vec<Vec<Change<'a>>> = Vec::new();
    for next in revisions.map(changes).filter(|next| !next.is_empty()) {
        let reverses = standing.last().is_some_and(|last| {
            last.len() == next.len() && last.iter().zip(&next).all(|(a, b)| a.is_reversed_by(b))
        });
        if reverses {
            standing.pop();
        } else {
            standing.push(next);
        }
    }
    standing.is_empty()
}

const TOOL_CALL: &str = "Tool call";
const CHECKPOINT: &str = "Checkpoint";

struct Origin<'a> {
    source: String,
    label: &'static str,
    at: DateTime<Utc>,
    run: Option<&'a RunId>,
}

fn add(changes: &mut Changes, path: String, lines: Vec<DiffLine>, origin: &Origin<'_>) {
    if path.is_empty() {
        return;
    }
    let revisions = changes.entry(path).or_default();
    if let Some(revision) = revisions
        .iter_mut()
        .find(|revision| revision.source == origin.source)
    {
        revision.extend(lines);
    } else {
        let mut revision = Revision::new(origin.source.clone(), origin.label, origin.at);
        revision.run = origin.run.cloned();
        revision.extend(lines);
        revisions.push(revision);
    }
}

/// The files an edit tool names when it reports no diff, as ACP agents may:
/// a write that sends only its path, a delete, or a move.
fn reported_without_diff(payload: &Value) -> Vec<FileDiff> {
    let note = match payload.get("kind").and_then(Value::as_str) {
        Some("edit") => "The agent changed this file without reporting the lines.",
        Some("delete") => "The agent deleted this file.",
        Some("move") => "The agent moved this file.",
        _ => return vec![],
    };
    let mut files: Vec<FileDiff> = Vec::new();
    for (path, _) in locations(payload) {
        if !files.iter().any(|file| file.path == path) {
            files.push(FileDiff {
                path: path.to_owned(),
                lines: vec![DiffLine::note(note)],
            });
        }
    }
    files
}

/// Builds the Turns list in the order things happened, so each file's
/// revisions read oldest to newest.
pub(super) fn collect(state: &ThreadState, root: Option<&Path>) -> TurnChanges {
    let mut turn = TurnChanges {
        outside: unseen_folders(state, root),
        ..TurnChanges::default()
    };
    let mut checkpoints = state.checkpoints.iter().peekable();
    for item in &state.turn_items {
        while let Some(checkpoint) =
            checkpoints.next_if(|checkpoint| checkpoint.created_at <= item.created_at)
        {
            add_checkpoint(&mut turn, checkpoint, root);
        }
        add_item(&mut turn, item, root);
    }
    for checkpoint in checkpoints {
        add_checkpoint(&mut turn, checkpoint, root);
    }
    turn.totals = turn
        .files
        .iter()
        .map(|(path, revisions)| (path.clone(), session_tally(revisions, &turn.snapshotted)))
        .collect();
    turn
}

/// Folders outside `root` where a turn ran commands that its snapshot does
/// not cover. A running turn is left out until its snapshot is in.
fn unseen_folders(state: &ThreadState, root: Option<&Path>) -> Vec<String> {
    let Some(root) = root else {
        return Vec::new();
    };
    let mut unseen: Vec<PathBuf> = Vec::new();
    for item in &state.turn_items {
        if item.status == TurnItemStatus::Cancelled {
            continue;
        }
        let Some(payload) = &item.payload else {
            continue;
        };
        let snapshot = state
            .checkpoints
            .iter()
            .find(|checkpoint| Some(&checkpoint.run_id) == item.run_id.as_ref());
        let running = state
            .runs
            .iter()
            .any(|run| Some(&run.id) == item.run_id.as_ref() && !run.status.is_terminal());
        if running && snapshot.is_none() {
            continue;
        }
        for folder in command_folders(payload, root) {
            let folder = same_spelling(&folder);
            let covered = folder.starts_with(same_spelling(root))
                || snapshot.is_some_and(|snapshot| {
                    snapshot
                        .folders
                        .iter()
                        .any(|covered| folder.starts_with(same_spelling(Path::new(covered))))
                });
            if !covered && !unseen.iter().any(|known| known == folder) {
                unseen.push(folder.to_owned());
            }
        }
    }
    unseen
        .iter()
        .map(|folder| folder.to_string_lossy().into_owned())
        .collect()
}

fn add_item(turn: &mut TurnChanges, item: &TurnItem, root: Option<&Path>) {
    let Some(payload) = &item.payload else {
        return;
    };
    // A declined, failed or abandoned edit never reached the files; the
    // turn's snapshot records whatever did.
    if matches!(
        item.status,
        TurnItemStatus::Failed | TurnItemStatus::Cancelled
    ) {
        return;
    }
    let mut files = diff::file_diffs(payload);
    if files.is_empty() {
        files = reported_without_diff(payload);
    }
    let origin = Origin {
        source: item.id.to_string(),
        label: TOOL_CALL,
        at: item.created_at,
        run: item.run_id.as_ref(),
    };
    for file in files {
        add(
            &mut turn.files,
            workspace_label(&file.path, root),
            file.lines,
            &origin,
        );
    }
}

fn add_checkpoint(turn: &mut TurnChanges, checkpoint: &Checkpoint, root: Option<&Path>) {
    if checkpoint.status == CheckpointStatus::Failed {
        // What it did record, such as another worktree, still counts.
        turn.failed += 1;
    } else {
        turn.snapshotted.insert(checkpoint.run_id.clone());
    }
    let origin = Origin {
        source: checkpoint.id.to_string(),
        label: CHECKPOINT,
        at: checkpoint.created_at,
        run: Some(&checkpoint.run_id),
    };
    let diff = checkpoint.diff.as_deref().unwrap_or_default();
    for (path, lines) in diff::split_git_diff(diff) {
        add(
            &mut turn.files,
            workspace_label(&path, root),
            lines,
            &origin,
        );
    }
    // The file list is complete even where the stored diff was cut, and its
    // line counts cover binary and cut files alike.
    for file in &checkpoint.files {
        let path = workspace_label(&file.path, root);
        let mut noted = false;
        let revision = match turn
            .files
            .get_mut(&path)
            .and_then(|revisions| revisions.iter_mut().find(|r| r.source == origin.source))
        {
            Some(revision) => revision,
            None => {
                let note = DiffLine::note("This turn changed too much to keep every file's lines.");
                add(&mut turn.files, path.clone(), vec![note], &origin);
                noted = true;
                let Some(revision) = turn
                    .files
                    .get_mut(&path)
                    .and_then(|revisions| revisions.last_mut())
                else {
                    continue;
                };
                revision
            }
        };
        let total = Tally {
            added: file.added_lines as usize,
            removed: file.removed_lines as usize,
        };
        let kept = revision.tally;
        if !noted && (kept.added < total.added || kept.removed < total.removed) {
            let note = DiffLine::note("The rest of this file's changes are too long to keep.");
            revision.extend(vec![note]);
        }
        revision.tally = total;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    use meridian_core::domain::{Checkpoint, CheckpointFile, TurnItem, TurnItemKind};
    use meridian_core::ids::{CheckpointId, ThreadId, TurnItemId};
    use serde_json::json;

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
    fn a_turn_snapshot_lists_files_no_tool_reported() {
        // The agent edited `src/a.rs` with a shell command: no tool diff.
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
                // Turn one: two edits, then the snapshot of what they did.
                tool(&first, 1, TurnItemStatus::Completed, edit("/w/c.rs", ten)),
                tool(
                    &first,
                    2,
                    TurnItemStatus::Completed,
                    edit("/w/c.rs", "@@ -3 +3 @@\n-3\n+three\n"),
                ),
                // Turn two predates snapshots: its tool call counts.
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
                // Turn three: a snapshot alone.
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
        // The OpenCode `write` from a real thread: a path and no diff block.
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
                // A read names locations too, and is not a change.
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
                // Ignored and outside files are in no snapshot either.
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
        // A failed snapshot says nothing about the file.
        state.checkpoints[0].status = CheckpointStatus::Failed;
        assert!(listed(&collect(&state, root)).contains(&("undone.rs", 2, 2)));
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
            // The agent's own report of the same edit is the same file.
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
        // Without a root there is no inside to be outside of.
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
}
