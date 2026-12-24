#[cfg(test)]
mod tests;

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

pub fn parse_unified(text: &str) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    for section in sections(text) {
        lines.extend(section.lines);
    }
    lines
}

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
    Leading,
    Git,
    Body,
}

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

fn side_path(path: &str, prefix: &str) -> Option<String> {
    let path = unquote(path.strip_suffix('\t').unwrap_or(path));
    if path == "/dev/null" {
        return None;
    }
    Some(path.strip_prefix(prefix).unwrap_or(&path).to_owned())
}

fn git_header_path(rest: &str) -> Option<String> {
    if rest.starts_with('"') {
        let (_, after) = quoted(rest)?;
        let new = unquote(after.trim_start());
        return Some(new.strip_prefix("b/").unwrap_or(&new).to_owned());
    }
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

fn unquote(path: &str) -> String {
    match quoted(path) {
        Some((text, rest)) if rest.trim().is_empty() => text,
        _ => path.to_owned(),
    }
}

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
