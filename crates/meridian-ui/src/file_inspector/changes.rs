//! Collects the file changes a thread made, from tool diffs and checkpoints,
//! and parses file references out of tool payloads and reply links.

use crate::timeline::{self, DiffLine, DiffLineKind, FileDiff};
use chrono::{DateTime, Utc};
use meridian_core::domain::ThreadState;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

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
    let mut paths = vec![];
    if let Some(locations) = payload.get("locations").and_then(Value::as_array) {
        for location in locations {
            if let Some(path) = location.get("path").and_then(Value::as_str) {
                let line = location
                    .get("line")
                    .and_then(Value::as_u64)
                    .map(|line| line as usize)
                    .filter(|line| *line > 0);
                paths.push((path.to_owned(), line));
            }
        }
    }
    if paths.is_empty() {
        for diff in timeline::file_diffs(payload) {
            paths.push((diff.path, None));
        }
    }
    paths
}

/// Displays a path relative to the workspace root when it is inside it.
pub(super) fn workspace_label(path: &str, root: Option<&Path>) -> String {
    let path = path.strip_prefix("file://").unwrap_or(path);
    // Component-wise, so `/tmp/app-data` is not inside a root of `/tmp/app`.
    if let Some(rest) = root.and_then(|root| Path::new(path).strip_prefix(root).ok()) {
        return rest.to_string_lossy().into_owned();
    }
    path.trim_start_matches("./").to_owned()
}

pub(super) struct Revision {
    pub source: String,
    pub label: &'static str,
    /// Replaces the ordinal and time in the revision's label, such as
    /// "vs origin/main" for a branch comparison.
    pub detail: Option<String>,
    pub at: DateTime<Utc>,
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

/// Splits a multi-file git diff into per-file diffs, dropping the diff
/// headers the timeline's parser does not need. Header lines only come
/// before a file's first hunk: inside a hunk, `--- x` is a removed `-- x`.
pub(super) fn split_git_diff(diff: &str) -> Vec<(String, Vec<DiffLine>)> {
    let mut files = vec![];
    let mut path = String::new();
    let mut lines: Vec<DiffLine> = vec![];
    let mut in_header = false;
    let mut flush = |path: &mut String, lines: &mut Vec<DiffLine>| {
        if !path.is_empty() && !lines.is_empty() {
            files.push((std::mem::take(path), std::mem::take(lines)));
        }
    };
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(&mut path, &mut lines);
            // "a/src/x b/src/x" — take the b-side, which is the new path.
            path = rest
                .rsplit_once(" b/")
                .map(|(_, path)| path.to_owned())
                .unwrap_or_default();
            in_header = true;
            continue;
        }
        if in_header {
            if line.starts_with("Binary files") {
                lines.push(DiffLine {
                    kind: DiffLineKind::Note,
                    text: "Binary file changed".to_owned(),
                });
            }
            if !line.starts_with("@@") {
                continue;
            }
            in_header = false;
        }
        if line.starts_with("\\ No newline") {
            continue;
        }
        let (kind, text) = if line.starts_with("@@") {
            (DiffLineKind::Hunk, line.to_owned())
        } else if let Some(rest) = line.strip_prefix('+') {
            (DiffLineKind::Add, rest.to_owned())
        } else if let Some(rest) = line.strip_prefix('-') {
            (DiffLineKind::Remove, rest.to_owned())
        } else {
            (
                DiffLineKind::Context,
                line.strip_prefix(' ').unwrap_or(line).to_owned(),
            )
        };
        lines.push(DiffLine { kind, text });
    }
    flush(&mut path, &mut lines);
    files
}

pub(super) fn collect(state: &ThreadState, root: Option<&Path>) -> Changes {
    let mut changes = Changes::new();
    let mut add = |files: Vec<FileDiff>, source: String, label, at| {
        for file in files {
            let path = workspace_label(&file.path, root);
            if !path.is_empty() {
                let revisions = changes.entry(path).or_default();
                if let Some(revision) = revisions
                    .iter_mut()
                    .find(|revision| revision.source == source)
                {
                    revision.extend(file.lines);
                } else {
                    let mut revision = Revision::new(source.clone(), label, at);
                    revision.extend(file.lines);
                    revisions.push(revision);
                }
            }
        }
    };
    for item in &state.turn_items {
        if let Some(payload) = &item.payload {
            add(
                timeline::file_diffs(payload),
                item.id.to_string(),
                "Tool call",
                item.created_at,
            );
        }
    }
    for checkpoint in &state.checkpoints {
        if let Some(diff) = checkpoint
            .diff
            .as_deref()
            .filter(|diff| !diff.trim().is_empty())
        {
            let files = split_git_diff(diff)
                .into_iter()
                .map(|(path, lines)| FileDiff { path, lines })
                .collect();
            add(
                files,
                checkpoint.id.to_string(),
                "Checkpoint",
                checkpoint.created_at,
            );
        }
    }
    changes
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
    }

    #[test]
    fn splits_git_diffs_per_file() {
        let diff = "diff --git a/a.rs b/a.rs\nindex 111..222 100644\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-old\n+new\ndiff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@\n-x\n+y\n";
        let files = split_git_diff(diff);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, "a.rs");
        assert_eq!(files[1].0, "b.rs");
        assert!(files[0].1.iter().any(|line| line.kind == DiffLineKind::Add));
    }

    #[test]
    fn hunk_lines_that_look_like_headers_stay_in_the_diff() {
        let diff = "diff --git a/q.sql b/q.sql\nindex 1..2 100644\n--- a/q.sql\n+++ b/q.sql\n@@ -1,2 +1,2 @@\n--- old comment\n+++ new heading\n context\ndiff --git a/logo.png b/logo.png\nnew file mode 100644\nBinary files /dev/null and b/logo.png differ\n";
        let files = split_git_diff(diff);
        assert_eq!(files.len(), 2);
        let texts = files[0]
            .1
            .iter()
            .map(|line| (line.kind.clone(), line.text.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            texts,
            [
                (DiffLineKind::Hunk, "@@ -1,2 +1,2 @@"),
                (DiffLineKind::Remove, "-- old comment"),
                (DiffLineKind::Add, "++ new heading"),
                (DiffLineKind::Context, "context"),
            ]
        );
        assert_eq!(files[1].1[0].text, "Binary file changed");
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
}
