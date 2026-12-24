//! Selecting text changes nothing else. Each control, shortcut and gesture
//! runs in two identical windows, one of which has text selected, and both
//! have to end up the same.

use super::*;
use meridian_core::domain::{
    Checkpoint, CheckpointFile, CheckpointStatus, ProviderRequestKind, Run, RuntimeRequest,
    ThreadState, TurnItem, TurnItemStatus,
};
use meridian_core::ids::{CheckpointId, RunId, RuntimeRequestId, TurnItemId};
use meridian_server::terminal::TerminalSnapshot;
use meridian_ui::client::ClientUpdate;
use meridian_ui::theme::Motion;

/// Shows the last reply whole, with more of the conversation above it.
const SHORT: f32 = 1400.0;

const REPLY: &str = concat!(
    "The quick `brown fox` jumps over the dog. See the [guide](https://example.org/a) ",
    "or [the code](src/main.rs:3).\n\n- One\n- [x] Two\n\n1. First\n\n> Quoted\n\n",
    "| Name | Link |\n|---|---|\n| cell | [site](https://example.org/b) |\n\n",
    "```rust\nfn main() {}\n```\n\nLast words.",
);

/// A conversation with every kind of entry the timeline draws.
struct Scene {
    project: meridian_core::domain::Project,
    threads: Vec<meridian_core::domain::Thread>,
    state: ThreadState,
}

impl Scene {
    fn new() -> Self {
        let project = support::project();
        let thread = support::thread(&project.id, "Everything", "replay");
        let other = support::thread(&project.id, "Another thread", "replay");
        let now = support::now();
        let run = |ordinal, status, error: Option<&str>| Run {
            id: RunId::new(),
            thread_id: thread.id.clone(),
            ordinal,
            status,
            trigger_message_id: None,
            root_node_id: None,
            created_at: now,
            started_at: Some(now - chrono::TimeDelta::seconds(10)),
            completed_at: Some(now),
            error: error.map(str::to_owned),
            metadata: Default::default(),
        };
        let runs = vec![
            run(1, RunStatus::Completed, None),
            run(2, RunStatus::Failed, Some("The agent stopped early")),
        ];
        let diff =
            json!([{"type": "diff", "path": "a.txt", "oldText": "old\n", "newText": "new\n"}]);
        let items = [
            (TurnItemKind::UserMessage, None, "My question", Value::Null),
            (TurnItemKind::Reasoning, None, "A `thought`.", Value::Null),
            (
                TurnItemKind::ToolCall,
                Some("Ran ls"),
                "first\nsecond",
                json!({"kind": "execute", "rawInput": {"command": "ls"}, "exitCode": 0,
                    "cwd": "/tmp", "durationMs": 12, "content": diff}),
            ),
            (
                TurnItemKind::ToolCall,
                Some("Edit a.txt"),
                "done",
                json!({"kind": "edit", "content": diff}),
            ),
            (
                TurnItemKind::AssistantMessage,
                None,
                "Narration.",
                Value::Null,
            ),
            (
                TurnItemKind::ToolCall,
                Some("Ran pwd"),
                "/tmp",
                json!({"kind": "execute", "rawInput": {"command": "pwd"}}),
            ),
            (
                TurnItemKind::Plan,
                None,
                "",
                json!({"explanation": "Why", "entries": [
                    {"content": "Step one", "status": "completed"},
                    {"content": "Step two", "status": "in_progress"}]}),
            ),
            (TurnItemKind::ProposedPlan, None, "A **plan**.", Value::Null),
            (TurnItemKind::Error, None, "It broke.", Value::Null),
            (TurnItemKind::Notification, None, "A notice.", Value::Null),
            (
                TurnItemKind::AssistantMessage,
                None,
                "A claim[^1].\n\n[^1]: The source.",
                Value::Null,
            ),
            (TurnItemKind::AssistantMessage, None, REPLY, Value::Null),
        ];
        let turn_items = items
            .into_iter()
            .enumerate()
            .map(|(index, (kind, title, text, payload))| TurnItem {
                id: TurnItemId::new(),
                thread_id: thread.id.clone(),
                run_id: Some(runs[0].id.clone()),
                parent_item_id: None,
                ordinal: index as u32 + 1,
                kind,
                status: TurnItemStatus::Completed,
                title: title.map(str::to_owned),
                text: Some(text.to_owned()),
                payload: Some(payload),
                created_at: now,
                updated_at: now,
            })
            .collect();
        let request = |kind, prompt: &str, payload| RuntimeRequest {
            id: RuntimeRequestId::new(),
            thread_id: thread.id.clone(),
            run_id: Some(runs[0].id.clone()),
            parent_item_id: None,
            kind,
            prompt: prompt.to_owned(),
            payload,
            created_at: now,
            resolved_at: None,
            decision: None,
            input_status: None,
        };
        let state = ThreadState {
            thread: Some(thread.clone()),
            turn_items,
            runtime_requests: vec![
                request(ProviderRequestKind::Command, "cargo test", None),
                request(
                    ProviderRequestKind::FileChange,
                    "Change a file",
                    Some(json!({"content": diff})),
                ),
            ],
            checkpoints: vec![Checkpoint {
                id: CheckpointId::new(),
                thread_id: thread.id.clone(),
                run_id: runs[0].id.clone(),
                ordinal: 1,
                status: CheckpointStatus::Completed,
                commit_id: Some("head".to_owned()),
                parent_commit_id: Some("base".to_owned()),
                files: vec![CheckpointFile {
                    path: "a.txt".to_owned(),
                    added_lines: 1,
                    removed_lines: 1,
                }],
                diff: Some(
                    "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n"
                        .to_owned(),
                ),
                error: None,
                folders: vec![],
                repositories: vec![],
                workspace: None,
                revert: None,
                created_at: now,
            }],
            runs,
            ..ThreadState::default()
        };
        Self {
            project,
            threads: vec![thread, other],
            state,
        }
    }

    /// Opens the scene scrolled to its end, with or without text selected.
    fn open(&self, height: f32, selected: bool) -> View {
        let mut shell = Shell::default()
            .with_clock(support::now())
            .with_motion(Motion::Reduced);
        shell.apply(ClientUpdate::Connected);
        shell.apply(ClientUpdate::Projects(vec![self.project.clone()]));
        shell.apply(ClientUpdate::Threads(self.threads.clone()));
        shell.apply(ClientUpdate::Providers(vec![support::provider(
            "replay",
            "Replay (offline)",
        )]));
        shell.model.select_thread(self.threads[0].id.clone());
        shell.apply(ClientUpdate::ThreadState {
            load_id: 1,
            thread_id: self.threads[0].id.clone(),
            state: Box::new(self.state.clone()),
        });
        shell.take_commands();
        let mut view = Harness::builder()
            .with_step_dt(1.0 / 60.0)
            .with_size(egui::vec2(1280.0, height))
            .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), shell);
        view.run_steps(20);
        // Both windows see the same pointer path; only one sees the button.
        let from = before(&view, "The quick", "quick");
        let end = before(&view, "Last words", " words");
        if selected {
            drag(&mut view, from, end);
            let text = copied(&mut view).concat();
            assert!(text.starts_with("quick brown") && text.ends_with("Last"));
        } else {
            for pos in [from, from, from + (end - from) * 0.5, end] {
                to(&mut view, pos);
            }
            view.run_steps(4);
        }
        view
    }
}

/// Everything a person or another process could notice: what is on screen
/// and where, what has focus, and what was sent, opened or copied.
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
        // The root has no bounds.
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

/// Ids minted by the click itself differ between any two windows.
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
    // Tall enough to hold the whole conversation, so every control is hit.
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
    for (role, label, rect) in &found {
        let run = |selected| {
            let mut view = scene.open(height, selected);
            to(&mut view, rect.center());
            button(&mut view, rect.center(), true, Modifiers::NONE);
            button(&mut view, rect.center(), false, Modifiers::NONE);
            // The release frame's own commands.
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
    }
}

#[test]
fn every_key_does_the_same_with_text_selected() {
    let scene = Scene::new();
    let command = Modifiers::COMMAND;
    for (pressed, modifiers) in [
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
    ] {
        // A short window, so a stray scroll would move what is on screen.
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
    }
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
    // Out and back again.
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
    // Long enough apart not to count as a triple click.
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
            // "shelloutput" in base64, as the server sends it.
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

    // The terminal's own selection still starts, follows and copies.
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
    // The thread title in the header has always been a stop; chat text is not one.
    let mut stops = Vec::new();
    for _ in 0..60 {
        key(&mut view, Key::Tab, Modifiers::NONE);
        let focused = view
            .query_all(egui_kittest::kittest::By::new().recursive(true))
            .find(|node| node.is_focused())
            .map(|node| {
                let data = node.accesskit_node();
                // Text carries its words as the node's value, not its label.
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

/// Presses and releases inside one frame, as a quick tap does. The harness
/// otherwise gives every queued event a frame of its own.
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
    // Far enough apart not to count as a double click.
    view.run_steps(40);
    // Over an existing selection, as well as on fresh text.
    drag(&mut view, beta, gamma);
    view.run_steps(40);
    tap(&mut view, gamma, Modifiers::NONE);
    assert_eq!(copied(&mut view), Vec::<String>::new());
    // The tap still anchors a shift-click.
    view.run_steps(40);
    tap(&mut view, beta, Modifiers::SHIFT);
    assert_eq!(copied(&mut view), ["beta"]);
}
