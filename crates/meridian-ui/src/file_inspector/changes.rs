mod collect;
#[cfg(test)]
mod tests;

use crate::diff::{self, DiffLine, DiffLineKind};
use chrono::{DateTime, Utc};
pub(super) use collect::collect;
use collect::{CHECKPOINT, TOOL_CALL};
use meridian_core::ids::RunId;
use meridian_server::checkpoint::evidence::same_spelling;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

pub struct FileSelection {
    pub path: String,
    pub line: Option<usize>,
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

pub(super) fn workspace_label(path: &str, root: Option<&Path>) -> String {
    let path = path.strip_prefix("file://").unwrap_or(path);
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
    pub detail: Option<String>,
    pub at: DateTime<Utc>,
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

#[derive(Default)]
pub(super) struct TurnChanges {
    pub files: Changes,
    pub totals: BTreeMap<String, Tally>,
    pub outside: Vec<String>,
    pub failed: usize,
    pub taken_back: BTreeMap<String, Reverted>,
    snapshotted: HashSet<RunId>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Reverted {
    pub here: bool,
    pub elsewhere: bool,
}

impl Reverted {
    pub fn undo_hint(self) -> &'static str {
        match (self.here, self.elsewhere) {
            (false, true) => "They were reverted in the original thread.",
            (true, true) => {
                "Some were reverted in the original thread. Undo on the turn’s card puts back the rest."
            }
            _ => "Undo on the turn’s card puts them back.",
        }
    }
}

impl TurnChanges {
    pub fn all_taken_back(&self) -> Reverted {
        self.taken_back
            .values()
            .fold(Reverted::default(), |all, file| Reverted {
                here: all.here || file.here,
                elsewhere: all.elsewhere || file.elsewhere,
            })
    }
}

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

#[derive(Default)]
struct Change<'a> {
    old_at: Option<usize>,
    new_at: Option<usize>,
    removed: Vec<&'a str>,
    added: Vec<&'a str>,
}

impl Change<'_> {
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
