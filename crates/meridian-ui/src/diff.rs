//! Reads the diffs agents report and Git produces into display lines. Tool
//! cards, approvals, turn checkpoints and the Git tabs all parse through
//! here, so a file's lines and counts read the same wherever it appears.

use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    Add,
    Remove,
    Context,
    Hunk,
    Note,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub lines: Vec<DiffLine>,
}

impl DiffLine {
    pub(crate) fn note(text: impl Into<String>) -> Self {
        Self {
            kind: DiffLineKind::Note,
            text: text.into(),
        }
    }
}

/// Extracts file diffs from a tool or approval payload. Codex sends one
/// entry per file under `changes`: a unified diff for an update, the whole
/// file for an add or a delete, and `movePath` when the update also renamed
/// the file. ACP agents send old and new text as `diff` content blocks,
/// either directly or under `toolCall`.
pub fn file_diffs(payload: &Value) -> Vec<FileDiff> {
    let mut diffs = vec![];
    if let Some(changes) = payload.get("changes").and_then(Value::as_array) {
        for change in changes {
            let path = change.get("path").and_then(Value::as_str).unwrap_or("file");
            let text = change.get("diff").and_then(Value::as_str).unwrap_or("");
            let moved_to = change
                .get("movePath")
                .and_then(Value::as_str)
                .filter(|to| !to.is_empty() && *to != path);
            if let Some(to) = moved_to {
                // Codex appends the destination to the patch text as well.
                let suffix = format!("\n\nMoved to: {to}");
                let text = text.strip_suffix(suffix.as_str()).unwrap_or(text);
                let mut lines = vec![DiffLine::note(format!("Moved from {path}"))];
                lines.extend(parse_unified(text));
                diffs.push(FileDiff {
                    path: to.to_owned(),
                    lines,
                });
                diffs.push(FileDiff {
                    path: path.to_owned(),
                    lines: vec![DiffLine::note(format!("Moved to {to}"))],
                });
                continue;
            }
            let lines = match change.get("kind").and_then(Value::as_str) {
                Some("add") if !looks_like_patch(text) => whole_file(text, DiffLineKind::Add),
                Some("delete") if !looks_like_patch(text) => whole_file(text, DiffLineKind::Remove),
                _ => parse_unified(text),
            };
            diffs.push(FileDiff {
                path: path.to_owned(),
                lines,
            });
        }
    }
    for block in diff_content(payload) {
        if block.get("type").and_then(Value::as_str) != Some("diff") {
            continue;
        }
        let path = block.get("path").and_then(Value::as_str).unwrap_or("file");
        let old = block.get("oldText").and_then(Value::as_str).unwrap_or("");
        let new = block.get("newText").and_then(Value::as_str).unwrap_or("");
        let unified = similar::TextDiff::from_lines(old, new)
            .unified_diff()
            .context_radius(3)
            .to_string();
        diffs.push(FileDiff {
            path: path.to_owned(),
            lines: parse_unified(&unified),
        });
    }
    diffs
}

/// Whether a payload carries any file diff, without parsing one.
pub fn has_file_diffs(payload: &Value) -> bool {
    payload
        .get("changes")
        .and_then(Value::as_array)
        .is_some_and(|changes| !changes.is_empty())
        || diff_content(payload).any(|block| block["type"] == "diff")
}

fn diff_content(payload: &Value) -> impl Iterator<Item = &Value> {
    payload
        .get("content")
        .or_else(|| payload.pointer("/toolCall/content"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// A whole file's text is a patch only when it opens like one: a hunk, or
/// the `---`/`+++` header pair. A Markdown rule or front matter is not.
fn looks_like_patch(text: &str) -> bool {
    text.starts_with("@@ -") || (text.starts_with("--- ") && text.contains("\n+++ "))
}

fn whole_file(text: &str, kind: DiffLineKind) -> Vec<DiffLine> {
    text.lines()
        .map(|line| DiffLine {
            kind: kind.clone(),
            text: line.to_owned(),
        })
        .collect()
}

/// The display lines of a unified diff, one file or many, without headers.
pub fn parse_unified(text: &str) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    for section in sections(text) {
        lines.extend(section.lines);
    }
    lines
}

/// Splits a multi-file Git diff into per-file lines, keyed by the file's
/// current path: the new path of a rename, the old path of a deletion.
pub fn split_git_diff(diff: &str) -> Vec<(String, Vec<DiffLine>)> {
    let mut files = Vec::new();
    for section in sections(diff) {
        if let Some(path) = section.path {
            files.push((path, section.lines));
        }
    }
    files
}

pub fn diff_stats(diffs: &[FileDiff]) -> (usize, usize) {
    diffs
        .iter()
        .flat_map(|diff| &diff.lines)
        .fold((0, 0), |(added, removed), line| match line.kind {
            DiffLineKind::Add => (added + 1, removed),
            DiffLineKind::Remove => (added, removed + 1),
            _ => (added, removed),
        })
}

#[derive(Default)]
struct Section {
    path: Option<String>,
    lines: Vec<DiffLine>,
    created: bool,
    deleted: bool,
}

impl Section {
    /// A file Git listed with no lines still changed: say how.
    fn finish(&mut self) {
        if self.path.is_some() && self.lines.is_empty() {
            self.lines.push(DiffLine::note(if self.created {
                "Added an empty file"
            } else if self.deleted {
                "Deleted an empty file"
            } else {
                "No text changes"
            }));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Header {
    /// Before a single-file patch's first hunk: only `---`, `+++` and
    /// `index` lines are headers here.
    Leading,
    /// After `diff --git`: Git writes only headers until the first hunk.
    Git,
    Body,
}

/// Header lines only come before a file's first hunk. Inside a hunk,
/// `--- x` is a removed `-- x` and `+++ x` an added `++ x`.
fn sections(text: &str) -> Vec<Section> {
    let mut sections = Vec::new();
    let mut section = Section::default();
    let mut header = Header::Leading;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let next = Section {
                path: git_header_path(rest),
                ..Section::default()
            };
            sections.push(std::mem::replace(&mut section, next));
            header = Header::Git;
            continue;
        }
        if line.starts_with("@@") {
            header = Header::Body;
        } else if header == Header::Git {
            read_git_header(&mut section, line);
            continue;
        } else if header == Header::Leading {
            if line.starts_with("--- ") || line.starts_with("+++ ") || line.starts_with("index ") {
                continue;
            }
            header = Header::Body;
        }
        if !line.starts_with("\\ No newline") {
            section.lines.push(body_line(line));
        }
    }
    sections.push(section);
    for section in &mut sections {
        section.finish();
    }
    // Text before the first `diff --git` belongs to no file; drop the
    // empty lead-in of a Git diff.
    if sections.len() > 1 && sections[0].lines.is_empty() {
        sections.remove(0);
    }
    sections
}

fn body_line(line: &str) -> DiffLine {
    let (kind, text) = if line.starts_with("@@") {
        (DiffLineKind::Hunk, line)
    } else if let Some(rest) = line.strip_prefix('+') {
        (DiffLineKind::Add, rest)
    } else if let Some(rest) = line.strip_prefix('-') {
        (DiffLineKind::Remove, rest)
    } else {
        (
            DiffLineKind::Context,
            line.strip_prefix(' ').unwrap_or(line),
        )
    };
    DiffLine {
        kind,
        text: text.to_owned(),
    }
}

fn read_git_header(section: &mut Section, line: &str) {
    if let Some(path) = line.strip_prefix("+++ ") {
        if let Some(path) = side_path(path, "b/") {
            section.path = Some(path);
        }
    } else if let Some(path) = line.strip_prefix("--- ") {
        if section.path.is_none() {
            section.path = side_path(path, "a/");
        }
    } else if let Some(path) = line
        .strip_prefix("rename to ")
        .or_else(|| line.strip_prefix("copy to "))
    {
        section.path = Some(unquote(path));
    } else if let Some(path) = line.strip_prefix("rename from ") {
        section
            .lines
            .push(DiffLine::note(format!("Renamed from {}", unquote(path))));
    } else if let Some(path) = line.strip_prefix("copy from ") {
        section
            .lines
            .push(DiffLine::note(format!("Copied from {}", unquote(path))));
    } else if line.starts_with("Binary files ") {
        section.lines.push(DiffLine::note("Binary file changed"));
    } else if line.starts_with("new file mode") {
        section.created = true;
    } else if line.starts_with("deleted file mode") {
        section.deleted = true;
    } else if let Some(mode) = line.strip_prefix("new mode ") {
        section
            .lines
            .push(DiffLine::note(format!("File mode changed to {mode}")));
    }
}

/// The path on one side of a `---`/`+++` line; None for `/dev/null`. Git
/// ends the line with a tab when the path holds a space.
fn side_path(path: &str, prefix: &str) -> Option<String> {
    let path = unquote(path.strip_suffix('\t').unwrap_or(path));
    if path == "/dev/null" {
        return None;
    }
    Some(path.strip_prefix(prefix).unwrap_or(&path).to_owned())
}

/// The new path in `a/<old> b/<new>`. Both sides are equal unless Git found
/// a rename, and then a later `rename to` line names the file anyway.
fn git_header_path(rest: &str) -> Option<String> {
    if rest.starts_with('"') {
        let (_, after) = quoted(rest)?;
        let new = unquote(after.trim_start());
        return Some(new.strip_prefix("b/").unwrap_or(&new).to_owned());
    }
    // `a/` + P + ` b/` + P: equal sides split exactly in the middle, even
    // when P itself contains " b/".
    if rest.len() > 5 && (rest.len() - 5).is_multiple_of(2) {
        let half = (rest.len() - 5) / 2;
        if let (Some(old), Some(new)) = (
            rest.get(..half + 2).and_then(|old| old.strip_prefix("a/")),
            rest.get(half + 2..).and_then(|new| new.strip_prefix(" b/")),
        ) && old == new
        {
            return Some(new.to_owned());
        }
    }
    rest.rsplit_once(" b/").map(|(_, path)| path.to_owned())
}

/// Undoes Git's C-style quoting of unusual paths: `"caf\303\251.txt"`.
fn unquote(path: &str) -> String {
    match quoted(path) {
        Some((text, rest)) if rest.trim().is_empty() => text,
        _ => path.to_owned(),
    }
}

/// Reads one leading C-quoted string; returns it and the text after it.
fn quoted(text: &str) -> Option<(String, &str)> {
    let body = text.strip_prefix('"')?.as_bytes();
    let mut bytes = Vec::new();
    let mut index = 0;
    while let Some(&byte) = body.get(index) {
        index += 1;
        match byte {
            b'"' => {
                let rest = std::str::from_utf8(&body[index..]).ok()?;
                return Some((String::from_utf8_lossy(&bytes).into_owned(), rest));
            }
            b'\\' => {
                let (byte, length) = unescape(body.get(index..)?)?;
                bytes.push(byte);
                index += length;
            }
            other => bytes.push(other),
        }
    }
    None
}

/// One escape after a backslash: the byte it stands for and its length,
/// `\t` or the three octal digits of `\303`.
fn unescape(escape: &[u8]) -> Option<(u8, usize)> {
    let simple = |byte| match byte {
        b'n' => b'\n',
        b't' => b'\t',
        b'r' => b'\r',
        b'a' => 0x07,
        b'b' => 0x08,
        b'f' => 0x0c,
        b'v' => 0x0b,
        other => other,
    };
    match *escape.first()? {
        b'0'..=b'7' => {
            let digits = std::str::from_utf8(escape.get(..3)?).ok()?;
            Some((u8::from_str_radix(digits, 8).ok()?, 3))
        }
        byte => Some((simple(byte), 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kinds(lines: &[DiffLine]) -> Vec<(DiffLineKind, &str)> {
        lines
            .iter()
            .map(|line| (line.kind.clone(), line.text.as_str()))
            .collect()
    }

    fn stats(lines: &[DiffLine]) -> (usize, usize) {
        diff_stats(&[FileDiff {
            path: String::new(),
            lines: lines.to_vec(),
        }])
    }

    #[test]
    fn codex_changes_parse_as_unified_diffs() {
        let payload = json!({
            "changes": [{
                "path": "src/lib.rs",
                "kind": "update",
                "diff": "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n fn main() {\n-    old();\n+    new();\n"
            }]
        });
        let diffs = file_diffs(&payload);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].path, "src/lib.rs");
        assert_eq!(
            kinds(&diffs[0].lines),
            [
                (DiffLineKind::Hunk, "@@ -1,2 +1,2 @@"),
                (DiffLineKind::Context, "fn main() {"),
                (DiffLineKind::Remove, "    old();"),
                (DiffLineKind::Add, "    new();"),
            ]
        );
        assert_eq!(diff_stats(&diffs), (1, 1));
    }

    #[test]
    fn hunk_lines_that_look_like_headers_stay_in_a_tool_diff() {
        let payload = json!({"changes": [{
            "path": "q.sql",
            "kind": "update",
            "diff": "@@ -1,2 +1,2 @@\n--- old comment\n+++ new heading\n select 1;\n"
        }]});
        let diffs = file_diffs(&payload);
        assert_eq!(
            kinds(&diffs[0].lines),
            [
                (DiffLineKind::Hunk, "@@ -1,2 +1,2 @@"),
                (DiffLineKind::Remove, "-- old comment"),
                (DiffLineKind::Add, "++ new heading"),
                (DiffLineKind::Context, "select 1;"),
            ]
        );
    }

    #[test]
    fn added_and_deleted_files_count_every_line() {
        let payload = json!({"changes": [
            {"path": "new.txt", "kind": "add", "diff": "one\ntwo\n"},
            {"path": "notes.md", "kind": "add", "diff": "---\ntitle: Notes\n---\n# Notes\n\n- first\n+ second\n"},
            {"path": "old.rs", "kind": "delete", "diff": "fn a() {}\n--- not a header\n"},
            {"path": "empty.txt", "kind": "add", "diff": ""},
        ]});
        let diffs = file_diffs(&payload);
        assert_eq!(stats(&diffs[0].lines), (2, 0));
        assert_eq!(stats(&diffs[1].lines), (7, 0), "front matter is content");
        assert_eq!(diffs[1].lines[5].text, "- first");
        assert_eq!(stats(&diffs[2].lines), (0, 2));
        assert!(diffs[3].lines.is_empty());
        // An add that does arrive as a patch is still read as one.
        let patch =
            json!({"changes": [{"path": "p.txt", "kind": "add", "diff": "@@ -0,0 +1 @@\n+one\n"}]});
        assert_eq!(diff_stats(&file_diffs(&patch)), (1, 0));
    }

    #[test]
    fn codex_moves_list_the_destination_and_the_source() {
        let payload = json!({"changes": [{
            "path": "/w/src/old.rs",
            "kind": "update",
            "movePath": "/w/src/new.rs",
            "diff": "@@ -1 +1 @@\n-a\n+b\n\n\nMoved to: /w/src/new.rs"
        }]});
        let diffs = file_diffs(&payload);
        assert_eq!(diffs.len(), 2);
        assert_eq!(diffs[0].path, "/w/src/new.rs");
        assert_eq!(
            kinds(&diffs[0].lines),
            [
                (DiffLineKind::Note, "Moved from /w/src/old.rs"),
                (DiffLineKind::Hunk, "@@ -1 +1 @@"),
                (DiffLineKind::Remove, "a"),
                (DiffLineKind::Add, "b"),
            ]
        );
        assert_eq!(diffs[1].path, "/w/src/old.rs");
        assert_eq!(
            kinds(&diffs[1].lines),
            [(DiffLineKind::Note, "Moved to /w/src/new.rs")]
        );
        // A move onto its own path is an ordinary update.
        let same = json!({"changes": [{"path": "a", "kind": "update", "movePath": "a", "diff": "@@ -1 +1 @@\n-a\n+b\n"}]});
        assert_eq!(file_diffs(&same).len(), 1);
    }

    #[test]
    fn acp_diff_blocks_are_diffed_from_old_and_new_text() {
        let payload = json!({
            "toolCall": {"content": [
                {"type": "content", "content": {"type": "text", "text": "ignored"}},
                {"type": "diff", "path": "a.txt", "oldText": "keep\nold\n", "newText": "keep\nnew\nmore\n"}
            ]}
        });
        let diffs = file_diffs(&payload);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diff_stats(&diffs), (2, 1));
        // A removed `-- x` line survives the text diff too.
        let sql = json!({"content": [{"type": "diff", "path": "q.sql", "oldText": "-- x\nselect 1;\n", "newText": "select 1;\n"}]});
        assert_eq!(diff_stats(&file_diffs(&sql)), (0, 1));
    }

    #[test]
    fn splits_git_diffs_per_file() {
        let diff = "diff --git a/a.rs b/a.rs\nindex 111..222 100644\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-old\n+new\ndiff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@\n-x\n+y\n";
        let files = split_git_diff(diff);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, "a.rs");
        assert_eq!(files[1].0, "b.rs");
        assert!(files[0].1.iter().any(|line| line.kind == DiffLineKind::Add));
        assert_eq!(parse_unified(diff).len(), 6, "headers never become lines");
    }

    #[test]
    fn hunk_lines_that_look_like_headers_stay_in_the_diff() {
        let diff = "diff --git a/q.sql b/q.sql\nindex 1..2 100644\n--- a/q.sql\n+++ b/q.sql\n@@ -1,2 +1,2 @@\n--- old comment\n+++ new heading\n context\ndiff --git a/logo.png b/logo.png\nnew file mode 100644\nBinary files /dev/null and b/logo.png differ\n";
        let files = split_git_diff(diff);
        assert_eq!(files.len(), 2);
        assert_eq!(
            kinds(&files[0].1),
            [
                (DiffLineKind::Hunk, "@@ -1,2 +1,2 @@"),
                (DiffLineKind::Remove, "-- old comment"),
                (DiffLineKind::Add, "++ new heading"),
                (DiffLineKind::Context, "context"),
            ]
        );
        assert_eq!(files[1].0, "logo.png");
        assert_eq!(
            kinds(&files[1].1),
            [(DiffLineKind::Note, "Binary file changed")]
        );
    }

    #[test]
    fn git_headers_name_renames_deletions_empty_files_and_odd_paths() {
        let diff = concat!(
            "diff --git a/old name.rs b/new name.rs\nsimilarity index 100%\nrename from old name.rs\nrename to new name.rs\n",
            "diff --git a/gone.rs b/gone.rs\ndeleted file mode 100644\nindex 1..0\n--- a/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n",
            "diff --git a/empty.txt b/empty.txt\nnew file mode 100644\nindex 0000000..e69de29\n",
            "diff --git \"a/caf\\303\\251 b/x.txt\" \"b/caf\\303\\251 b/x.txt\"\nindex 1..2 100644\n--- \"a/caf\\303\\251 b/x.txt\"\n+++ \"b/caf\\303\\251 b/x.txt\"\n@@ -1 +1 @@\n-a\n+b\n",
            "diff --git a/a b/c b/a b/c\nindex 1..2 100644\n--- a/a b/c\t\n+++ b/a b/c\t\n@@ -1 +1 @@\n-a\n+b\n",
            "diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n",
        );
        let files = split_git_diff(diff);
        let paths = files
            .iter()
            .map(|(path, _)| path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            paths,
            [
                "new name.rs",
                "gone.rs",
                "empty.txt",
                "café b/x.txt",
                "a b/c",
                "run.sh"
            ]
        );
        assert_eq!(
            kinds(&files[0].1),
            [(DiffLineKind::Note, "Renamed from old name.rs")]
        );
        assert_eq!(stats(&files[1].1), (0, 1));
        assert_eq!(
            kinds(&files[2].1),
            [(DiffLineKind::Note, "Added an empty file")]
        );
        assert_eq!(stats(&files[3].1), (1, 1));
        assert_eq!(stats(&files[4].1), (1, 1));
        assert_eq!(
            kinds(&files[5].1),
            [(DiffLineKind::Note, "File mode changed to 100755")]
        );
    }

    #[test]
    fn header_paths_survive_without_side_lines() {
        // Equal sides split in the middle even when the path holds " b/".
        assert_eq!(git_header_path("a/x b/y b/x b/y").as_deref(), Some("x b/y"));
        assert_eq!(git_header_path("a/old b/new").as_deref(), Some("new"));
        assert_eq!(
            git_header_path("\"a/\\303\\251\" \"b/\\303\\251\"").as_deref(),
            Some("é")
        );
    }

    #[test]
    fn quoted_paths_decode_escapes() {
        assert_eq!(unquote("\"tab\\there\""), "tab\there");
        assert_eq!(unquote("\"quote\\\"d\""), "quote\"d");
        assert_eq!(unquote("\"back\\\\slash\""), "back\\slash");
        assert_eq!(unquote("plain.txt"), "plain.txt");
        assert_eq!(unquote("\"unterminated"), "\"unterminated");
        assert_eq!(unquote("\"\\101b\""), "Ab");
    }
}
