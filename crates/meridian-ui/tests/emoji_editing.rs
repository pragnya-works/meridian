//! An emoji behaves as one character in the real chat and composer: the
//! pointer, the arrow keys, deletion and copy never split it.

mod support;

#[path = "support/chat.rs"]
mod chat;

#[path = "support/clipboard.rs"]
mod clipboard;

use chat::chat;
use clipboard::copied;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Shape, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{RunStatus, TurnItemKind};
use meridian_ui::shell::Shell;
use serde_json::Value;

type View = Harness<'static, Shell>;

const FAMILY: &str = "👨‍👩‍👧";

fn view(reply: &str) -> View {
    chat(
        RunStatus::Completed,
        &[(TurnItemKind::AssistantMessage, None, reply, Value::Null)],
    )
}

/// A point `along` the way across `emoji` inside the painted text `text`.
fn over(view: &View, text: &str, emoji: &str, along: f32) -> Pos2 {
    view.output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Text(shape) if shape.galley.text() == text => {
                let first = text[..text.find(emoji)?].chars().count();
                let at = |index| {
                    let cursor = egui::text::CCursor::new(index);
                    shape.pos + shape.galley.pos_from_cursor(cursor).center().to_vec2()
                };
                let (from, to) = (at(first), at(first + emoji.chars().count()));
                Some(pos2(from.x + (to.x - from.x) * along, from.y))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("{emoji:?} in {text:?} is not painted"))
}

fn button(view: &mut View, pos: Pos2, pressed: bool) {
    view.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    view.step();
}

fn drag(view: &mut View, from: Pos2, to: Pos2) {
    view.event(Event::PointerMoved(from));
    view.step();
    button(view, from, true);
    for point in [from + (to - from) * 0.5, to] {
        view.event(Event::PointerMoved(point));
        view.step();
    }
    view.step();
    button(view, to, false);
    view.step();
}

fn key(view: &mut View, key: Key, modifiers: Modifiers) {
    view.event(Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    });
    view.step();
    view.step();
}

fn type_text(view: &mut View, text: &str) {
    view.event(Event::Text(text.to_owned()));
    view.step();
    view.step();
}

fn composer(view: &View) -> String {
    view.get_by_role(Role::MultilineTextInput)
        .accesskit_node()
        .value()
        .unwrap_or_default()
}

/// The composer holding `text`, with the cursor at its end.
fn typed(text: &str) -> View {
    let mut view = view("Hello.");
    view.get_by_role(Role::MultilineTextInput).focus();
    view.step();
    type_text(&mut view, text);
    assert_eq!(composer(&view), text);
    view
}

#[test]
fn a_drag_across_a_reply_copies_whole_emoji() {
    let text = format!("Hi {FAMILY} and 🇮🇳 bye");
    for (along, expected) in [(0.75, format!("Hi {FAMILY}")), (0.25, "Hi ".to_owned())] {
        let mut view = view(&text);
        let start = over(&view, &text, "Hi", 0.0);
        let end = over(&view, &text, FAMILY, along);
        drag(&mut view, start, end);
        assert_eq!(copied(&mut view), [expected], "released {along} across");
    }
    // Backwards, from the right half of the flag.
    let mut view = view(&text);
    let start = over(&view, &text, "🇮🇳", 0.75);
    let end = over(&view, &text, "and", 0.0);
    drag(&mut view, start, end);
    assert_eq!(copied(&mut view), ["and 🇮🇳"]);
}

#[test]
fn backspace_and_delete_remove_the_whole_emoji() {
    for emoji in [FAMILY, "👍🏽", "🇮🇳", "1️⃣", "❤️", "🏴󠁧󠁢󠁥󠁮󠁧󠁿"]
    {
        let mut view = typed(&format!("a{emoji}"));
        key(&mut view, Key::Backspace, Modifiers::NONE);
        assert_eq!(composer(&view), "a", "Backspace after {emoji}");

        let mut view = typed(&format!("{emoji}b"));
        key(&mut view, Key::ArrowLeft, Modifiers::NONE);
        key(&mut view, Key::ArrowLeft, Modifiers::NONE);
        key(&mut view, Key::Delete, Modifiers::NONE);
        assert_eq!(composer(&view), "b", "Delete before {emoji}");
    }
}

#[test]
fn other_scripts_still_delete_one_character_at_a_time() {
    let mut view = typed("কি");
    key(&mut view, Key::Backspace, Modifiers::NONE);
    assert_eq!(composer(&view), "ক");
}

#[test]
fn arrows_step_over_an_emoji() {
    let mut view = typed(&format!("a{FAMILY}b"));
    key(&mut view, Key::ArrowLeft, Modifiers::NONE);
    key(&mut view, Key::ArrowLeft, Modifiers::NONE);
    type_text(&mut view, "<");
    assert_eq!(composer(&view), format!("a<{FAMILY}b"));
    key(&mut view, Key::ArrowRight, Modifiers::NONE);
    type_text(&mut view, ">");
    assert_eq!(composer(&view), format!("a<{FAMILY}>b"));
}

#[test]
fn shift_arrow_selects_the_whole_emoji() {
    let mut view = typed(&format!("a{FAMILY}"));
    key(&mut view, Key::ArrowLeft, Modifiers::SHIFT);
    assert_eq!(copied(&mut view), [FAMILY]);
}

#[test]
fn a_click_on_the_right_half_of_an_emoji_lands_after_it() {
    let text = format!("a{FAMILY}b");
    for (along, expected) in [
        (0.75, format!("a{FAMILY}|b")),
        (0.25, format!("a|{FAMILY}b")),
    ] {
        let mut view = typed(&text);
        let point = over(&view, &text, FAMILY, along);
        view.event(Event::PointerMoved(point));
        view.step();
        button(&mut view, point, true);
        button(&mut view, point, false);
        view.step();
        type_text(&mut view, "|");
        assert_eq!(composer(&view), expected, "clicked {along} across");
    }
}
