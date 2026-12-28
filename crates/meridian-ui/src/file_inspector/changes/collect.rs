use super::{Changes, Revision, Tally, TurnChanges, locations, session_tally, workspace_label};
use crate::diff::{self, DiffLine, FileDiff};
use chrono::{DateTime, Utc};
use meridian_core::domain::{Checkpoint, CheckpointStatus, ThreadState, TurnItem, TurnItemStatus};
use meridian_core::ids::RunId;
use meridian_server::checkpoint::evidence::{command_folders, same_spelling};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(super) const TOOL_CALL: &str = "Tool call";
pub(super) const CHECKPOINT: &str = "Checkpoint";

struct Origin<'a> {
    pub(super) source: String,
    pub(super) label: &'static str,
    pub(super) at: DateTime<Utc>,
    pub(super) run: Option<&'a RunId>,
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

pub(crate) fn collect(state: &ThreadState, root: Option<&Path>) -> TurnChanges {
    let mut turn = TurnChanges {
        outside: unseen_folders(state, root),
        ..TurnChanges::default()
    };
    let mut checkpoints = state.checkpoints.iter().peekable();
    for item in state.own_items() {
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
    take_back(&mut turn, state, root);
    turn.totals = turn
        .files
        .iter()
        .map(|(path, revisions)| (path.clone(), session_tally(revisions, &turn.snapshotted)))
        .collect();
    turn
}

fn take_back(turn: &mut TurnChanges, state: &ThreadState, root: Option<&Path>) {
    let mut reverted = state
        .checkpoints
        .iter()
        .filter(|checkpoint| {
            let revert = checkpoint.revert.as_ref();
            revert.is_some_and(|revert| revert.status.is_in_effect())
        })
        .peekable();
    turn.reverted_elsewhere = reverted.peek().is_some()
        && reverted.all(|checkpoint| state.is_inherited(&checkpoint.run_id));
    let taken: HashSet<(&RunId, String)> = state
        .checkpoints
        .iter()
        .flat_map(|checkpoint| {
            let paths = state.files_taken_back(checkpoint);
            paths.map(|path| (&checkpoint.run_id, workspace_label(path, root)))
        })
        .collect();
    for (run, path) in taken {
        let Some(revisions) = turn.files.get_mut(&path) else {
            continue;
        };
        revisions.retain(|revision| revision.run.as_ref() != Some(run));
        if revisions.is_empty() {
            turn.files.remove(&path);
            turn.taken_back.insert(path);
        }
    }
}

fn unseen_folders(state: &ThreadState, root: Option<&Path>) -> Vec<String> {
    let Some(root) = root else {
        return Vec::new();
    };
    let mut unseen: Vec<PathBuf> = Vec::new();
    for item in state.own_items() {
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
