use super::{
    Changes, Reverted, Revision, Tally, TurnChanges, locations, session_tally, workspace_label,
};
use crate::diff::{self, DiffLine, FileDiff};
use chrono::{DateTime, Utc};
use meridian_core::domain::{Checkpoint, CheckpointStatus, ThreadState, TurnItem, TurnItemStatus};
use meridian_core::ids::RunId;
use meridian_server::checkpoint::evidence::{command_folders, same_spelling};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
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

struct Folders<'a> {
    root: Option<&'a Path>,
    inherited: HashMap<&'a RunId, Option<&'a Path>>,
    snapshots: HashMap<&'a RunId, &'a Checkpoint>,
}

impl<'a> Folders<'a> {
    fn new(state: &'a ThreadState, root: Option<&'a Path>) -> Self {
        let snapshots = (state.checkpoints.iter().rev())
            .map(|checkpoint| (&checkpoint.run_id, checkpoint))
            .collect::<HashMap<_, _>>();
        let ran_in = |run: &RunId| {
            let checkpoint = snapshots.get(run);
            checkpoint.and_then(|one| one.workspace.as_deref().map(Path::new))
        };
        let inherited = || state.runs.iter().filter(|run| run.is_inherited());
        let mut latest = inherited().find_map(|run| ran_in(&run.id));
        let inherited = inherited()
            .map(|run| {
                latest = ran_in(&run.id).or(latest);
                (&run.id, latest)
            })
            .collect();
        Self {
            root,
            inherited,
            snapshots,
        }
    }

    fn of(&self, run: Option<&RunId>) -> Option<&'a Path> {
        run.and_then(|run| self.inherited.get(run).copied())
            .unwrap_or(self.root)
    }

    fn label(&self, run: Option<&RunId>, path: &str) -> String {
        workspace_label(path, self.of(run).or(self.root))
    }
}

pub(crate) fn collect(state: &ThreadState, root: Option<&Path>) -> TurnChanges {
    let folders = Folders::new(state, root);
    let mut turn = TurnChanges {
        outside: unseen_folders(state, &folders),
        ..TurnChanges::default()
    };
    let mut checkpoints = state.checkpoints.iter().peekable();
    for item in &state.turn_items {
        while let Some(checkpoint) =
            checkpoints.next_if(|checkpoint| checkpoint.created_at <= item.created_at)
        {
            add_checkpoint(&mut turn, checkpoint, &folders);
        }
        add_item(&mut turn, item, &folders);
    }
    for checkpoint in checkpoints {
        add_checkpoint(&mut turn, checkpoint, &folders);
    }
    take_back(&mut turn, state, &folders);
    turn.totals = turn
        .files
        .iter()
        .map(|(path, revisions)| (path.clone(), session_tally(revisions, &turn.snapshotted)))
        .collect();
    turn
}

fn take_back(turn: &mut TurnChanges, state: &ThreadState, folders: &Folders<'_>) {
    let mut taken: HashMap<(&RunId, String), Reverted> = HashMap::new();
    for checkpoint in &state.checkpoints {
        for path in state.files_taken_back(checkpoint) {
            let run = &checkpoint.run_id;
            let reverted = taken
                .entry((run, folders.label(Some(run), path)))
                .or_default();
            for start in state.taking_back(checkpoint, path) {
                let elsewhere = state.is_inherited(&start.run_id);
                reverted.elsewhere |= elsewhere;
                reverted.here |= !elsewhere;
            }
        }
    }
    let mut gone: BTreeMap<String, Reverted> = BTreeMap::new();
    for ((run, path), reverted) in taken {
        let Some(revisions) = turn.files.get_mut(&path) else {
            continue;
        };
        revisions.retain(|revision| revision.run.as_ref() != Some(run));
        let all = gone.entry(path).or_default();
        all.here |= reverted.here;
        all.elsewhere |= reverted.elsewhere;
    }
    for (path, reverted) in gone {
        if turn.files.get(&path).is_some_and(Vec::is_empty) {
            turn.files.remove(&path);
            turn.taken_back.insert(path, reverted);
        }
    }
}

fn unseen_folders(state: &ThreadState, folders: &Folders<'_>) -> Vec<String> {
    let working = state
        .runs
        .iter()
        .filter(|run| !run.status.is_terminal())
        .map(|run| &run.id)
        .collect::<HashSet<_>>();
    let mut unseen: Vec<PathBuf> = Vec::new();
    for item in &state.turn_items {
        if item.status == TurnItemStatus::Cancelled {
            continue;
        }
        let Some(payload) = &item.payload else {
            continue;
        };
        let run = item.run_id.as_ref();
        let Some(root) = folders.of(run) else {
            continue;
        };
        let snapshot = run.and_then(|run| folders.snapshots.get(run));
        if snapshot.is_none() && run.is_some_and(|run| working.contains(run)) {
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

fn add_item(turn: &mut TurnChanges, item: &TurnItem, folders: &Folders<'_>) {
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
            folders.label(item.run_id.as_ref(), &file.path),
            file.lines,
            &origin,
        );
    }
}

fn add_checkpoint(turn: &mut TurnChanges, checkpoint: &Checkpoint, folders: &Folders<'_>) {
    let run = Some(&checkpoint.run_id);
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
        add(&mut turn.files, folders.label(run, &path), lines, &origin);
    }
    for file in &checkpoint.files {
        let path = folders.label(run, &file.path);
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
