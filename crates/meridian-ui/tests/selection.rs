//! Any part of a conversation can be selected with the pointer and copied.

mod support;

#[path = "support/chat.rs"]
mod chat;

#[path = "selection/isolation.rs"]
mod isolation;

use chat::chat;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, OutputCommand, PointerButton, Pos2, Shape, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{RunStatus, TurnItemKind};
use meridian_ui::shell::Shell;
use serde_json::{Value, json};

type View = Harness<'static, Shell>;

fn reply(text: &str) -> View {
    chat(
        RunStatus::Completed,
        &[(TurnItemKind::AssistantMessage, None, text, Value::Null)],
    )
}

/// The middle of the line right before `needle`, inside the painted text
/// that starts with `text`.
fn before(view: &View, text: &str, needle: &str) -> Pos2 {
    view.output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Text(shape) if shape.galley.text().starts_with(text) => {
                let byte = shape.galley.text().find(needle)?;
                let index = shape.galley.text()[..byte].chars().count();
                let cursor = egui::text::CCursor::new(index);
                Some(shape.pos + shape.galley.pos_from_cursor(cursor).center().to_vec2())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("{needle:?} in {text:?} is not painted"))
}

fn to(view: &mut View, pos: Pos2) {
    view.event(Event::PointerMoved(pos));
    view.step();
}

fn button(view: &mut View, pos: Pos2, pressed: bool, modifiers: Modifiers) {
    view.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    });
    view.step();
}

fn press(view: &mut View, pos: Pos2) {
    to(view, pos);
    button(view, pos, true, Modifiers::NONE);
}

fn release(view: &mut View, pos: Pos2) {
    button(view, pos, false, Modifiers::NONE);
    view.step();
}

fn drag(view: &mut View, from: Pos2, end: Pos2) {
    press(view, from);
    to(view, from + (end - from) * 0.5);
    to(view, end);
    view.step();
    release(view, end);
}

/// What the copy shortcut puts on the clipboard.
fn copied(view: &mut View) -> Vec<String> {
    view.event(Event::Copy);
    view.step();
    view.output()
        .platform_output
        .commands
        .iter()
        .filter_map(|command| match command {
            OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_drag_copies_exactly_the_characters_it_covers_in_either_direction() {
    let mut view = reply("The quick `brown fox` jumps over **the lazy** dog.");
    let start = before(&view, "The quick", "quick");
    let end = before(&view, "The quick", " lazy");
    drag(&mut view, start, end);
    assert_eq!(copied(&mut view), ["quick brown fox jumps over the"]);
    drag(&mut view, end, start);
    assert_eq!(copied(&mut view), ["quick brown fox jumps over the"]);
}

#[test]
fn one_drag_spans_every_block_and_the_next_message() {
    let source = concat!(
        "## Plan\n\nFirst paragraph.\n\n1. Alpha\n2. Beta\n   - Gamma\n\n",
        "> Quoted\n\n```rust\nfn a() {\n    b();\n}\n```\n\n",
        "| Name | Link |\n|---|---|\n| one | [two `x`](https://example.org) |\n| three | four |",
    );
    let mut view = chat(
        RunStatus::Completed,
        &[
            (TurnItemKind::UserMessage, None, "My question", Value::Null),
            (TurnItemKind::AssistantMessage, None, source, Value::Null),
            (
                TurnItemKind::AssistantMessage,
                None,
                "The end.",
                Value::Null,
            ),
        ],
    );
    let start = before(&view, "My question", "question");
    let end = before(&view, "The end.", " end");
    drag(&mut view, start, end);
    assert_eq!(
        copied(&mut view),
        [concat!(
            "question\n\nPlan\nFirst paragraph.\n1. Alpha\n2. Beta\nGamma\n\n",
            "Quoted\n\nfn a() {\n    b();\n}\n\n",
            "Name Link\none two x\nthree four\n\nThe",
        )]
    );
}

#[test]
fn margins_and_gaps_select_the_text_beside_them() {
    let mut view = reply("One short line.\n\nAnother short line.");
    let start = before(&view, "One", "short");
    let line = before(&view, "Another", "short");
    press(&mut view, start);
    // Right of the first line's end, then in the gap under it.
    to(&mut view, pos2(start.x + 400.0, start.y));
    view.step();
    assert_eq!(copied(&mut view), ["short line."]);
    // Left of the second line selects up to its beginning only.
    to(&mut view, pos2(line.x - 300.0, line.y));
    view.step();
    to(&mut view, line);
    view.step();
    release(&mut view, line);
    assert_eq!(copied(&mut view), ["short line.\n\nAnother "]);
}

fn long_chat() -> View {
    let text = (0..80)
        .map(|index| format!("Paragraph {index} ends."))
        .collect::<Vec<_>>()
        .join("\n\n");
    reply(&text)
}

fn scroll(view: &mut View, points: f32) {
    view.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, points),
        source: egui::MouseWheelSource::Wheel,
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    view.run();
}

fn painted(view: &View, text: &str) -> bool {
    view.output().shapes.iter().any(|entry| {
        matches!(&entry.shape, Shape::Text(shape) if shape.galley.text() == text
            && entry.clip_rect.intersects(shape.visual_bounding_rect()))
    })
}

#[test]
fn a_selection_survives_scrolling_both_ends_out_of_view() {
    let mut view = long_chat();
    let start = before(&view, "Paragraph 70 ", "70");
    let end = before(&view, "Paragraph 72 ", " ends");
    drag(&mut view, start, end);
    let expected = ["70 ends.\n\nParagraph 71 ends.\n\nParagraph 72"];
    assert_eq!(copied(&mut view), expected);
    scroll(&mut view, 1600.0);
    assert!(!painted(&view, "Paragraph 72 ends."));
    assert!(!painted(&view, "Paragraph 70 ends."));
    assert_eq!(copied(&mut view), expected);
    scroll(&mut view, -1600.0);
    assert!(painted(&view, "Paragraph 72 ends."));
    assert_eq!(copied(&mut view), expected);
}

#[test]
fn dragging_past_the_edge_scrolls_and_keeps_selecting() {
    let mut view = long_chat();
    let start = before(&view, "Paragraph 79 ", " ends");
    press(&mut view, start);
    let above = pos2(start.x, 20.0);
    to(&mut view, above);
    assert!(!painted(&view, "Paragraph 50 ends."));
    // Bounded: each step scrolls a little further up.
    for _ in 0..600 {
        if painted(&view, "Paragraph 50 ends.") {
            break;
        }
        view.step();
    }
    assert!(painted(&view, "Paragraph 50 ends."));
    release(&mut view, above);
    let text = copied(&mut view).pop().expect("a long selection");
    assert!(
        text.ends_with("Paragraph 78 ends.\n\nParagraph 79"),
        "{text}"
    );
    let first = text.matches("ends.").count();
    assert!(
        (29..60).contains(&first),
        "{first} paragraphs were selected"
    );
}

#[test]
fn links_stay_clickable_and_can_be_dragged_over_or_from() {
    let mut view = reply(concat!(
        "See the [usage guide](https://example.org/a) first.\n\n",
        "| Where |\n|---|\n| [notes](https://example.org/b) |"
    ));
    let opened = |view: &View| {
        view.output()
            .platform_output
            .commands
            .iter()
            .any(|command| matches!(command, OutputCommand::OpenUrl(_)))
    };
    let start = before(&view, "See the", "guide");
    let end = before(&view, "See the", " first");
    press(&mut view, start);
    to(&mut view, end);
    view.step();
    button(&mut view, end, false, Modifiers::NONE);
    assert!(!opened(&view), "a drag from a link does not follow it");
    assert_eq!(copied(&mut view), ["guide"]);
    let link = view.get_by_role_and_label(Role::Link, "notes").rect();
    press(&mut view, link.center());
    button(&mut view, link.center(), false, Modifiers::NONE);
    assert!(opened(&view), "a click in a table cell follows its link");
}

#[test]
fn clicks_select_words_and_paragraphs_and_anchor_a_shift_click() {
    let mut view = reply("Alpha beta gamma.\n\nDelta epsilon.");
    let beta = before(&view, "Alpha", "eta");
    let click = |view: &mut View, pos, modifiers| {
        to(view, pos);
        button(view, pos, true, modifiers);
        button(view, pos, false, modifiers);
    };
    click(&mut view, beta, Modifiers::NONE);
    assert!(
        copied(&mut view).is_empty(),
        "a plain click selects nothing"
    );
    click(&mut view, beta, Modifiers::NONE);
    assert_eq!(copied(&mut view), ["beta"]);
    click(&mut view, beta, Modifiers::NONE);
    assert_eq!(copied(&mut view), ["Alpha beta gamma."]);
    view.event(Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    view.step();
    assert!(copied(&mut view).is_empty());

    let epsilon = before(&view, "Delta", " epsilon");
    let mut view = reply("Alpha beta gamma.\n\nDelta epsilon.");
    click(&mut view, beta, Modifiers::NONE);
    view.event(Event::ModifiersChanged(Modifiers::SHIFT));
    click(&mut view, epsilon, Modifiers::SHIFT);
    view.event(Event::ModifiersChanged(Modifiers::NONE));
    view.step();
    assert_eq!(copied(&mut view), ["eta gamma.\n\nDelta"]);
}

#[test]
fn the_composer_owns_copy_once_it_has_focus() {
    let mut view = reply("Alpha beta gamma.");
    let start = before(&view, "Alpha", "beta");
    let end = before(&view, "Alpha", " gamma");
    // A drag does not blur a text field by itself, so start from a focused one.
    view.get_by_role(Role::MultilineTextInput).focus();
    view.step();
    view.event(Event::Text("draft".to_owned()));
    view.step();
    assert!(view.get_by_role(Role::MultilineTextInput).is_focused());
    drag(&mut view, start, end);
    assert_eq!(copied(&mut view), ["beta"]);
    view.get_by_role(Role::MultilineTextInput).focus();
    view.step();
    view.event(Event::Key {
        key: Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    });
    view.step();
    assert_eq!(copied(&mut view), ["draft"]);
}

#[test]
fn tool_output_diffs_and_documents_for_the_old_viewer_are_selectable() {
    let payload = json!({
        "kind": "execute",
        "rawInput": {"command": "ls"},
        "content": [{"type": "diff", "path": "a.txt", "oldText": "old\n", "newText": "new\n"}],
    });
    let mut view = chat(
        RunStatus::Completed,
        &[(
            TurnItemKind::ToolCall,
            Some("Ran ls"),
            "first\nsecond line",
            payload,
        )],
    );
    view.get_by_role_and_label(Role::Button, "Command: ls")
        .click();
    view.run();
    let (start, end) = (
        before(&view, "first\nsecond", "second"),
        before(&view, "first\nsecond", " line"),
    );
    drag(&mut view, start, end);
    assert_eq!(copied(&mut view), ["second"]);
    let (start, end) = (before(&view, "− old", "old"), before(&view, "+ new", "ew"));
    drag(&mut view, start, end);
    assert_eq!(copied(&mut view), ["old\n+ n"]);
    // Selecting never toggled the row.
    assert_eq!(
        view.get_by_role_and_label(Role::Button, "Command: ls")
            .accesskit_node()
            .data()
            .is_expanded(),
        Some(true)
    );

    let mut view = reply("A long claim[^1].\n\n[^1]: The source.");
    let (start, end) = (
        before(&view, "A long", "long"),
        before(&view, "A long", " claim"),
    );
    drag(&mut view, start, end);
    assert_eq!(copied(&mut view), ["long"]);
}

#[test]
fn a_selection_stays_put_while_the_conversation_grows() {
    let mut view = reply("Alpha beta gamma.");
    let start = before(&view, "Alpha", "beta");
    let end = before(&view, "Alpha", " gamma");
    drag(&mut view, start, end);
    let items = &mut view.state_mut().model.thread.as_mut().unwrap().turn_items;
    let mut next = items[0].clone();
    next.id = meridian_core::ids::TurnItemId::new();
    next.ordinal += 1;
    next.text = Some("A later reply. ".repeat(40));
    items.push(next);
    view.run();
    assert!(painted(&view, "A later reply. ".repeat(40).trim_end()));
    assert_eq!(copied(&mut view), ["beta"]);
}
