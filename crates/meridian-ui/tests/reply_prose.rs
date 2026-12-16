//! Replies are set as prose, and tool rows say what ran.

mod support;

#[path = "support/chat.rs"]
mod chat;

use chat::chat;

use egui::accesskit::Role;
use egui::epaint::TextShape;
use egui::{FontFamily, Shape};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{RunStatus, TurnItemKind};
use meridian_ui::shell::Shell;
use serde_json::{Value, json};

fn reply(text: &str) -> Harness<'static, Shell> {
    chat(
        RunStatus::Completed,
        &[(TurnItemKind::AssistantMessage, None, text, Value::Null)],
    )
}

fn painted<'a>(harness: &'a Harness<'_, Shell>, prefix: &str) -> &'a TextShape {
    harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Text(text) if text.galley.job.text.starts_with(prefix) => Some(text),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{prefix:?} is not painted"))
}

#[test]
fn paragraphs_have_open_lines_a_bounded_measure_and_real_bold() {
    let body = "The page inherits its fonts from the desktop window. ".repeat(6);
    let view = reply(&format!("{body}**Same theme.** Done."));
    let text = painted(&view, "The page");
    let rows = &text.galley.rows;
    assert!(rows.len() > 2);
    assert_eq!(rows[1].pos.y - rows[0].pos.y, 23.0);
    for row in rows {
        assert!(
            row.row.glyphs.len() <= 100,
            "{} characters",
            row.row.glyphs.len()
        );
    }
    let job = &text.galley.job;
    let bold = job
        .sections
        .iter()
        .find(|section| job.text[section.byte_range.start.0..].starts_with("Same theme."))
        .expect("the bold run is its own section");
    assert_eq!(
        bold.format.font_id.family,
        FontFamily::Name("semibold".into())
    );
}

#[test]
fn inline_code_sits_in_a_padded_round_chip_on_every_line_it_wraps_to() {
    let code = "cargo test --workspace --locked --all-targets ".repeat(4);
    let view = reply(&format!("Run `{}` first, then `fmt`.", code.trim_end()));
    let text = painted(&view, "Run ");
    let lines = text.galley.rows.len();
    assert!(lines > 1);
    let chips = view
        .output()
        .shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            Shape::Rect(rect)
                if rect.fill == meridian_ui::theme::surface_hover()
                    && text
                        .visual_bounding_rect()
                        .expand(8.0)
                        .contains_rect(rect.rect) =>
            {
                Some((rect.rect, rect.corner_radius))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(chips.len(), lines + 1, "{chips:?}");
    for (index, (chip, radius)) in chips.iter().enumerate() {
        assert_eq!(radius.nw, 5);
        assert!(
            chip.height() < 23.0,
            "chips on neighboring lines never touch"
        );
        for (other, _) in &chips[index + 1..] {
            assert!(!chip.intersects(*other));
        }
    }
}

#[test]
fn links_open_from_the_pointer_and_the_keyboard_without_joining_their_sentence() {
    let mut view = reply(
        "See the [usage `guide`](https://example.org/usage) and [notes](https://example.org/notes).",
    );
    // A click spans frames, and each frame reports only its own commands.
    let opened =
        |view: &mut Harness<'_, Shell>| {
            (0..4)
                .filter_map(|_| {
                    view.step();
                    view.output().platform_output.commands.iter().find_map(
                        |command| match command {
                            egui::OutputCommand::OpenUrl(open) => Some(open.url.clone()),
                            _ => None,
                        },
                    )
                })
                .collect::<Vec<_>>()
        };
    view.get_by_label("See the usage guide and notes.");
    view.get_by_role_and_label(Role::Link, "usage guide")
        .click();
    assert_eq!(opened(&mut view), ["https://example.org/usage"]);
    view.get_by_role_and_label(Role::Link, "notes").focus();
    view.step();
    assert!(view.get_by_role_and_label(Role::Link, "notes").is_focused());
    // `key_press` adds a release frame, which would hide this one's commands.
    view.event(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    assert_eq!(opened(&mut view), ["https://example.org/notes"]);
}

#[test]
fn structure_the_prose_layout_does_not_cover_still_renders() {
    for (source, expected) in [
        ("Before\n\n![Chart](missing.png)\n\nAfter", "After"),
        ("A claim[^1].\n\n[^1]: The source.", "The source."),
        ("> [!NOTE]\n> Heads up.", "Heads up."),
        (
            "Use Vec<String> and <br> as text",
            "Use Vec<String> and <br> as text",
        ),
        ("- [x] Done\n- [ ] Open", "Open"),
        ("> Quoted\n\n---\n\nLast", "Last"),
        ("1. One\n\n   ```sh\n   ls\n   ```\n2. Two", "Two"),
    ] {
        let view = reply(source);
        assert!(
            view.query_all_by_label_contains(expected).next().is_some(),
            "{source:?} lost {expected:?}"
        );
    }
}

#[test]
fn a_row_titled_by_program_shows_the_command_that_ran() {
    let command = "cd ~/work && rg -n \"set_fonts\" crates\nls";
    let mut view = chat(
        RunStatus::Completed,
        &[
            (
                TurnItemKind::ToolCall,
                Some("Ran rg, ls"),
                "ok",
                json!({"kind": "execute", "rawInput": {"command": command}}),
            ),
            (
                TurnItemKind::ToolCall,
                Some("Ran gh"),
                "ok",
                json!({"kind": "execute", "rawInput": {"command": "  "}}),
            ),
            (
                TurnItemKind::ToolCall,
                Some("Check the branch"),
                "ok",
                json!({"kind": "execute", "rawInput": {"command": "git branch"}}),
            ),
        ],
    );
    painted(&view, "rg -n \"set_fonts\" crates");
    painted(&view, "gh");
    painted(&view, "Check the branch");
    // The row trims the folder change; opening it shows the whole command.
    assert!(view.query_by_label(command).is_none());
    view.get_by_role_and_label(Role::Button, &format!("Command: {command}"))
        .click();
    view.run();
    view.get_by_label(command);
}

#[test]
fn summaries_count_the_work_and_fold_before_narration_in_stopped_runs() {
    let run = |command: &str| json!({"kind": "execute", "rawInput": {"command": command}});
    let rows = [
        (
            TurnItemKind::ToolCall,
            Some("Read lines 1-9 in ~/a/lib.rs"),
            "x",
            run("sed"),
        ),
        (
            TurnItemKind::ToolCall,
            Some("Read lines 9-20 in ~/a/lib.rs"),
            "x",
            run("sed"),
        ),
        (
            TurnItemKind::ToolCall,
            Some("Ran cargo"),
            "x",
            run("cargo check"),
        ),
        (
            TurnItemKind::ToolCall,
            Some("Ran cargo"),
            "x",
            run("cargo check"),
        ),
        (TurnItemKind::Reasoning, None, "Fine.", Value::Null),
        (
            TurnItemKind::ToolCall,
            Some("theme"),
            "x",
            json!({"kind": "search"}),
        ),
        (
            TurnItemKind::AssistantMessage,
            None,
            "Now the tests.",
            Value::Null,
        ),
    ];
    let label = "Read 1 file, ran 1 search, ran 2 commands";
    let view = chat(RunStatus::Interrupted, &rows);
    let summary = view.get_by_role_and_label(Role::Button, label);
    assert_eq!(summary.accesskit_node().data().is_expanded(), Some(false));
    let view = chat(RunStatus::Failed, &rows);
    assert!(view.query_by_label(label).is_none());
}

#[test]
fn only_the_newest_reply_keeps_its_copy_button_in_view() {
    let mut view = chat(
        RunStatus::Completed,
        &[
            (TurnItemKind::UserMessage, None, "Question", Value::Null),
            (
                TurnItemKind::AssistantMessage,
                None,
                "First answer",
                Value::Null,
            ),
            (
                TurnItemKind::AssistantMessage,
                None,
                "Last answer",
                Value::Null,
            ),
        ],
    );
    let shown = |view: &Harness<'_, Shell>| {
        view.query_all_by_role(Role::Button)
            .filter(|node| {
                node.accesskit_node()
                    .label()
                    .is_some_and(|label| label.starts_with("Copy "))
            })
            .map(|node| {
                let button = node.rect();
                view.output().shapes.iter().any(|entry| {
                    matches!(&entry.shape, Shape::Rect(rect)
                        if rect.brush.is_some() && button.contains_rect(rect.rect))
                })
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(shown(&view), [false, false, true]);
    view.get_by_label("First answer").hover();
    view.step();
    assert_eq!(shown(&view), [false, true, true]);
    view.get_by_role_and_label(Role::Button, "Copy message")
        .focus();
    view.step();
    assert!(shown(&view)[0], "focus reveals the button too");
}
