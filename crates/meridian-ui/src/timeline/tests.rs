use super::diff_view::{Heading, MAX_DIFF_LINES, diff_view};
use super::status::format_elapsed;
use super::tool_call::display_command;
use crate::diff::file_diffs;
use crate::theme;
use egui::Id;
use serde_json::json;

#[test]
fn elapsed_time_counts_in_tenths_like_the_loading_state() {
    assert_eq!(format_elapsed(-250), "0.0s");
    assert_eq!(format_elapsed(99), "0.0s");
    assert_eq!(format_elapsed(2_450), "2.4s");
    assert_eq!(format_elapsed(59_999), "59.9s");
    assert_eq!(format_elapsed(60_000), "1m 0.0s");
    assert_eq!(format_elapsed(65_320), "1m 5.3s");
    assert_eq!(format_elapsed(3_725_900), "62m 5.9s");
}

#[test]
fn diffs_paint_code_in_the_syntax_palette_behind_their_change_signs() {
    let payload = json!({
        "changes": [{
            "path": "/tmp/picker.py",
            "kind": "update",
            "diff": "@@ -1,2 +1,2 @@\n import json\n-name = 'old'\n+print(\"new\")  # done\n"
        }]
    });
    let diff = file_diffs(&payload).remove(0);
    let ctx = egui::Context::default();
    egui_extras::install_image_loaders(&ctx);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        crate::theme::install(ui.ctx());
        diff_view(
            ui,
            Id::unique("diff"),
            &diff,
            MAX_DIFF_LINES,
            Heading::Label,
            &mut None,
        );
    });
    output.textures_delta.clear();
    let rows = output
        .shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            egui::Shape::Text(text) => Some(&text.galley.job),
            _ => None,
        })
        .filter(|job| {
            [" @@", "+ ", "− ", "  "]
                .iter()
                .any(|sign| job.text.starts_with(sign))
        })
        .map(|job| {
            job.sections
                .iter()
                .map(|section| {
                    let range = section.byte_range.start.0..section.byte_range.end.0;
                    (job.text[range].trim().to_owned(), section.format.color)
                })
                .filter(|(text, _)| !text.is_empty())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let color = |row: &[(String, egui::Color32)], token: &str| {
        row.iter()
            .find(|(text, _)| text == token)
            .map(|(_, color)| *color)
    };
    let [hunk, context, removed, added] = rows.as_slice() else {
        panic!("expected four diff rows, got {rows:?}");
    };
    assert_eq!(hunk, &[("@@ -1,2 +1,2 @@".to_owned(), theme::text_faint())]);
    assert_eq!(color(context, "import"), Some(theme::syntax_keyword()));
    assert_eq!(color(removed, "−"), Some(theme::diff_del()));
    assert_eq!(color(removed, "'old'"), Some(theme::syntax_string()));
    assert_eq!(color(added, "+"), Some(theme::diff_add()));
    assert_eq!(color(added, "print"), Some(theme::syntax_function()));
    assert_eq!(color(added, "\"new\""), Some(theme::syntax_string()));
    assert_eq!(color(added, "# done"), Some(theme::text_faint()));
}

#[test]
fn shell_wrappers_are_unwrapped_for_display() {
    assert_eq!(display_command("/bin/zsh -lc 'cargo test'"), "cargo test");
    assert_eq!(display_command("bash -c \"ls -la\""), "ls -la");
    assert_eq!(
        display_command("Run `/opt/homebrew/bin/zsh -lc 'rm -rf build'`"),
        "rm -rf build"
    );
    assert_eq!(display_command("git status"), "git status");
    assert_eq!(
        display_command("python -c 'print(1)'"),
        "python -c 'print(1)'"
    );
}
