use super::{
    DiffLine, DiffLineKind, FileDiff, diff_stats, file_diffs, git_header_path, parse_unified,
    split_git_diff, unquote,
};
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
