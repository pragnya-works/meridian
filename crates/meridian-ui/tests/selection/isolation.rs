#[path = "isolation/cores.rs"]
mod cores;
#[path = "isolation/scene.rs"]
mod scene;

use super::*;
use cores::on_every_core;
use meridian_server::terminal::TerminalSnapshot;
use meridian_ui::client::ClientUpdate;
use scene::{SHORT, Scene};

fn outcome(view: &mut View, steps: usize) -> Vec<String> {
    let mut seen = Vec::new();
    for _ in 0..steps {
        view.step();
        for command in &view.output().platform_output.commands {
            if !matches!(command, OutputCommand::TextSelectionSettled(_)) {
                seen.push(format!("{command:?}"));
            }
        }
    }
    for command in view.state_mut().take_commands() {
        seen.push(without_new_ids(&format!("{command:?}")));
    }
    for node in view.query_all(egui_kittest::kittest::By::new().recursive(true)) {
        let data = node.accesskit_node();
        if data.role() == Role::TextRun {
            continue;
        }
        let Some(bounds) = data.raw_bounds() else {
            continue;
        };
        seen.push(format!(
            "{:?} {:?} {:?} open={:?} focus={} at {:.0},{:.0} {:.0}x{:.0}",
            data.role(),
            data.label(),
            data.value(),
            data.data().is_expanded(),
            node.is_focused(),
            bounds.x0,
            bounds.y0,
            bounds.width(),
            bounds.height(),
        ));
    }
    seen
}

fn without_new_ids(text: &str) -> String {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .filter(|word| word.len() < 32)
        .collect::<Vec<_>>()
        .join(" ")
}

fn assert_same(plain: &[String], selected: &[String], action: &str) {
    if let Some(index) =
        (0..plain.len().max(selected.len())).find(|&index| plain.get(index) != selected.get(index))
    {
        panic!(
            "{action} differs with text selected:\n  without: {:?}\n  with:    {:?}",
            plain.get(index),
            selected.get(index)
        );
    }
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
}

fn controls(view: &View) -> Vec<(Role, String, egui::Rect)> {
    view.query_all(egui_kittest::kittest::By::new().recursive(true))
        .filter(|node| {
            node.accesskit_node().raw_bounds().is_some()
                && !matches!(
                    node.accesskit_node().role(),
                    Role::Label | Role::TextRun | Role::Window | Role::GenericContainer
                )
        })
        .map(|node| {
            let data = node.accesskit_node();
            (data.role(), data.label().unwrap_or_default(), node.rect())
        })
        .filter(|(.., rect)| rect.is_positive() && rect.top() >= 0.0)
        .collect()
}

#[test]
fn every_control_does_the_same_with_text_selected() {
    let scene = Scene::new();
    let height = 3200.0;
    let found = controls(&scene.open(height, false));
    assert_eq!(
        found.len(),
        controls(&scene.open(height, true)).len(),
        "selecting adds or removes no control"
    );
    let names = found
        .iter()
        .map(|(_, label, _)| label.as_str())
        .collect::<Vec<_>>();
    for expected in [
        "Copy code",
        "guide",
        "the code",
        "Copy response",
        "Copy message",
        "Terminal",
        "New thread",
    ] {
        assert!(
            names.contains(&expected),
            "{expected} is missing: {names:?}"
        );
    }
    on_every_core(&found, |(role, label, rect)| {
        let run = |selected| {
            let mut view = scene.open(height, selected);
            to(&mut view, rect.center());
            button(&mut view, rect.center(), true, Modifiers::NONE);
            button(&mut view, rect.center(), false, Modifiers::NONE);
            let mut seen = view
                .output()
                .platform_output
                .commands
                .iter()
                .filter(|command| !matches!(command, OutputCommand::TextSelectionSettled(_)))
                .map(|command| format!("{command:?}"))
                .collect::<Vec<_>>();
            seen.extend(outcome(&mut view, 20));
            seen
        };
        assert_same(&run(false), &run(true), &format!("{role:?} {label:?}"));
    });
}

#[test]
fn every_key_does_the_same_with_text_selected() {
    let scene = Scene::new();
    let command = Modifiers::COMMAND;
    let keys = [
        (Key::ArrowUp, Modifiers::NONE),
        (Key::ArrowDown, Modifiers::NONE),
        (Key::ArrowLeft, Modifiers::NONE),
        (Key::ArrowRight, Modifiers::NONE),
        (Key::Home, Modifiers::NONE),
        (Key::End, Modifiers::NONE),
        (Key::PageUp, Modifiers::NONE),
        (Key::PageDown, Modifiers::NONE),
        (Key::Enter, Modifiers::NONE),
        (Key::Space, Modifiers::NONE),
        (Key::Backspace, Modifiers::NONE),
        (Key::Escape, Modifiers::NONE),
        (Key::Tab, Modifiers::NONE),
        (Key::Tab, Modifiers::SHIFT),
        (Key::ArrowUp, command),
        (Key::ArrowDown, command),
        (Key::N, command),
        (Key::B, command),
        (Key::Comma, command),
        (Key::Enter, command),
        (Key::Z, command),
    ];
    on_every_core(&keys, |&(pressed, modifiers)| {
        let run = |selected| {
            let mut view = scene.open(SHORT, selected);
            key(&mut view, pressed, modifiers);
            outcome(&mut view, 20)
        };
        assert_same(
            &run(false),
            &run(true),
            &format!("{modifiers:?} {pressed:?}"),
        );
    });
}

#[test]
fn wheel_paste_and_secondary_clicks_do_the_same_with_text_selected() {
    let scene = Scene::new();
    const SPOT: Pos2 = pos2(760.0, 400.0);
    let run = |selected, act: &dyn Fn(&mut View)| {
        let mut view = scene.open(SHORT, selected);
        to(&mut view, SPOT);
        act(&mut view);
        outcome(&mut view, 40)
    };
    type Act = dyn Fn(&mut View);
    let actions: [(&str, &Act); 4] = [
        ("wheel", &|view| {
            view.event(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, 300.0),
                source: egui::MouseWheelSource::Wheel,
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            });
        }),
        ("paste", &|view| {
            view.event(Event::Paste("pasted".to_owned()))
        }),
        ("text", &|view| view.event(Event::Text("typed".to_owned()))),
        ("secondary click", &|view| {
            for pressed in [true, false] {
                view.event(Event::PointerButton {
                    pos: SPOT,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
        }),
    ];
    for (name, act) in actions {
        assert_same(&run(false, act), &run(true, act), name);
    }
}

#[test]
fn the_composer_types_sends_and_undoes_the_same_after_a_selection() {
    let scene = Scene::new();
    let run = |selected| {
        let mut view = scene.open(SHORT, selected);
        view.get_by_role(Role::MultilineTextInput).click();
        view.run_steps(4);
        view.event(Event::Text("hello world".to_owned()));
        view.step();
        key(&mut view, Key::ArrowLeft, Modifiers::ALT);
        key(&mut view, Key::Backspace, Modifiers::NONE);
        view.event(Event::Paste(" big ".to_owned()));
        view.step();
        key(&mut view, Key::A, Modifiers::COMMAND);
        let copied = copied(&mut view);
        key(&mut view, Key::End, Modifiers::NONE);
        let typed = outcome(&mut view, 4);
        key(&mut view, Key::Enter, Modifiers::NONE);
        (copied, typed, outcome(&mut view, 20))
    };
    let (plain, selected) = (run(false), run(true));
    assert_eq!(plain.0, ["hello big world"]);
    assert_eq!(plain.0, selected.0);
    assert_same(&plain.1, &selected.1, "typing");
    assert_same(&plain.2, &selected.2, "sending");
}

#[test]
fn a_selection_at_rest_costs_no_repaints_and_no_widget_shares_an_id() {
    let scene = Scene::new();
    let delay = |view: &View| view.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    for height in [SHORT, 3200.0] {
        let (mut plain, mut selected) = (scene.open(height, false), scene.open(height, true));
        plain.run_steps(60);
        selected.run_steps(60);
        assert_eq!(delay(&plain), delay(&selected));
        for view in [&plain, &selected] {
            for entry in &view.output().shapes {
                if let Shape::Text(text) = &entry.shape {
                    assert!(
                        !text.galley.text().contains(" use of "),
                        "{}",
                        text.galley.text()
                    );
                }
            }
        }
    }
}

#[test]
fn an_empty_selection_never_copies() {
    let mut view = reply("Alpha beta gamma.\n\nDelta epsilon.");
    let (beta, gamma) = (
        before(&view, "Alpha", "beta"),
        before(&view, "Alpha", " gamma"),
    );
    press(&mut view, beta);
    to(&mut view, gamma);
    to(&mut view, beta);
    view.step();
    release(&mut view, beta);
    assert!(copied(&mut view).is_empty(), "a drag back to its start");
    for other in [PointerButton::Secondary, PointerButton::Middle] {
        for pressed in [true, false] {
            view.event(Event::PointerButton {
                pos: beta,
                button: other,
                pressed,
                modifiers: Modifiers::NONE,
            });
            view.step();
        }
        assert!(copied(&mut view).is_empty(), "a {other:?} click");
    }
    view.run_steps(40);
    drag(&mut view, beta, gamma);
    assert_eq!(copied(&mut view), ["beta"]);
    key(&mut view, Key::ArrowRight, Modifiers::NONE);
    assert!(
        copied(&mut view).is_empty(),
        "an arrow key ends a selection"
    );
}

#[test]
fn switching_or_losing_the_conversation_mid_drag_ends_the_selection() {
    let scene = Scene::new();
    let begin = || {
        let mut view = scene.open(SHORT, false);
        let from = before(&view, "The quick", "quick");
        press(&mut view, from);
        to(&mut view, from + vec2(60.0, 0.0));
        view.step();
        (view, from + vec2(60.0, 0.0))
    };
    let (mut view, pos) = begin();
    let other = scene.threads[1].id.clone();
    view.state_mut().model.select_thread(other);
    view.run_steps(3);
    to(&mut view, pos + vec2(0.0, 40.0));
    release(&mut view, pos);
    assert!(copied(&mut view).is_empty());

    let (mut view, pos) = begin();
    let state = view.state_mut().model.thread.as_mut().unwrap();
    state.turn_items.pop();
    view.run_steps(3);
    release(&mut view, pos);
    assert!(copied(&mut view).is_empty());
    let from = before(&view, "A claim", "claim");
    let end = from + vec2(30.0, 0.0);
    drag(&mut view, from, end);
    assert!(!copied(&mut view).is_empty(), "selection works afterwards");
}

#[test]
fn a_terminal_opened_from_the_keyboard_owns_copy_and_arrows() {
    let scene = Scene::new();
    let mut view = scene.open(SHORT, true);
    let thread_id = scene.threads[0].id.clone();
    view.get_by_role_and_label(Role::Button, "Terminal").focus();
    view.step();
    key(&mut view, Key::Enter, Modifiers::NONE);
    view.run_steps(10);
    let (rows, cols) = (24, 80);
    view.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread_id.clone(),
        result: Ok(TerminalSnapshot {
            thread_id: thread_id.clone(),
            session: 1,
            rows,
            cols,
            running: true,
            replay: "c2hlbGxvdXRwdXQ=".to_owned(),
            sequence: 1,
        }),
    });
    view.run_steps(10);
    assert!(view.get_by_label("Terminal output").is_focused());
    assert!(copied(&mut view).is_empty(), "the chat no longer owns copy");
    let place = |view: &View| before(view, "Last words", " words");
    let was = place(&view);
    view.state_mut().take_commands();
    key(&mut view, Key::ArrowUp, Modifiers::NONE);
    view.run_steps(4);
    assert_eq!(place(&view), was, "arrows stay in the terminal");
    let sent = format!("{:?}", view.state_mut().take_commands());
    assert!(sent.contains("TerminalInput"), "{sent}");

    let surface = view.get_by_label("Terminal output").rect();
    let glyph = |view: &View, text: &str| {
        view.output()
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Text(cell) if surface.contains(cell.pos) && cell.galley.text() == text => {
                    Some(cell.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("the terminal does not show {text:?}"))
    };
    let (start, end) = (glyph(&view, "s"), glyph(&view, "p"));
    press(&mut view, start);
    for step in 1..=10 {
        to(&mut view, start + (end - start) * (step as f32 / 10.0));
    }
    release(&mut view, end);
    if cfg!(target_os = "macos") {
        let text = copied(&mut view).concat();
        assert!(
            text.ends_with("outp") && "shelloutp".ends_with(&text),
            "{text:?}"
        );
    }
}

#[test]
fn keys_after_a_click_never_scroll_a_paragraph_taller_than_the_window() {
    let lines = (0..120)
        .map(|line| format!("Line {line}  \n"))
        .collect::<String>();
    let mut view = reply(&lines);
    let at = before(&view, "Line 0", "Line 110");
    let first = |view: &View| before(view, "Line 0", "Line 110");
    press(&mut view, at);
    release(&mut view, at);
    for pressed in [Key::Home, Key::ArrowUp, Key::ArrowLeft, Key::End] {
        for modifiers in [Modifiers::NONE, Modifiers::COMMAND] {
            key(&mut view, pressed, modifiers);
            view.run_steps(6);
            assert_eq!(first(&view), at, "{modifiers:?} {pressed:?}");
        }
    }
}

#[test]
fn tab_visits_controls_and_never_stops_at_text() {
    let mut view = Scene::new().open(3200.0, false);
    let mut stops = Vec::new();
    for _ in 0..60 {
        key(&mut view, Key::Tab, Modifiers::NONE);
        let focused = view
            .query_all(egui_kittest::kittest::By::new().recursive(true))
            .find(|node| node.is_focused())
            .map(|node| {
                let data = node.accesskit_node();
                let name = data.label().or_else(|| data.value());
                (data.role(), name.unwrap_or_default())
            });
        stops.extend(focused);
    }
    assert!(
        stops
            .iter()
            .all(|(role, name)| *role != Role::Label || name == "Everything"),
        "{stops:?}"
    );
    for expected in ["guide", "site", "Copy code", "Allow"] {
        assert!(
            stops.iter().any(|(_, label)| label == expected),
            "{stops:?}"
        );
    }
}

fn tap(view: &mut View, pos: Pos2, modifiers: Modifiers) {
    to(view, pos);
    let events = &mut view.input_mut().events;
    events.push(Event::ModifiersChanged(modifiers));
    events.extend([true, false].map(|pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }));
    view.step();
    view.event(Event::ModifiersChanged(Modifiers::NONE));
    view.run_steps(3);
}

#[test]
fn a_click_within_one_frame_never_arms_the_copy_shortcut() {
    let mut view = reply("Alpha beta gamma.\n\nDelta epsilon.");
    let beta = before(&view, "Alpha", "beta");
    let gamma = before(&view, "Alpha", " gamma");
    tap(&mut view, beta, Modifiers::NONE);
    assert_eq!(copied(&mut view), Vec::<String>::new());
    view.run_steps(40);
    drag(&mut view, beta, gamma);
    view.run_steps(40);
    tap(&mut view, gamma, Modifiers::NONE);
    assert_eq!(copied(&mut view), Vec::<String>::new());
    view.run_steps(40);
    tap(&mut view, beta, Modifiers::SHIFT);
    assert_eq!(copied(&mut view), ["beta"]);
}
