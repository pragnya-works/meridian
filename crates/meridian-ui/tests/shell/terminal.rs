use super::support::shell_with_thread;
use super::{harness, steps};
use egui::accesskit::Role;
use egui::epaint::Shape;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::Thread;
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

#[test]
fn the_terminal_button_opens_sizes_and_closes_the_integrated_terminal() {
    let (shell, _project, thread) = shell_with_thread("Terminal test");
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Terminal")
        .click();
    steps(&mut harness, 2);

    let commands = harness.state_mut().take_commands();
    assert!(commands.iter().any(|command| matches!(
        command,
        ClientCommand::OpenTerminal(input)
            if input.thread_id == thread.id && input.rows == 24 && input.cols == 80
    )));
    assert!(commands.iter().any(|command| matches!(
        command,
        ClientCommand::ResizeTerminal(input)
            if input.thread_id == thread.id && input.rows >= 4 && input.cols >= 20
    )));
    harness.get_by_role_and_label(Role::Button, "Terminal");
    harness.get_by_label("Live");

    harness
        .get_by_role_and_label(Role::Button, "Close terminal")
        .click();
    harness.run();
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(
                command,
                ClientCommand::CloseTerminal(input) if input.thread_id == thread.id
            ))
    );
}

#[test]
fn the_terminal_uses_the_right_sidebar_and_yields_it_to_changed_files() {
    let (shell, _project, _thread) = shell_with_thread("Terminal dock test");
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Terminal")
        .click();
    steps(&mut harness, 2);
    assert!(
        harness
            .query_all_by_label("Dock terminal on the right")
            .next()
            .is_none()
    );

    harness
        .get_by_role_and_label(Role::Button, "Changed files")
        .click();
    steps(&mut harness, 2);
    harness.get_by_label("Changed files");
}

#[test]
fn terminal_output_with_a_missing_glyph_does_not_panic_the_ui() {
    let (shell, _project, thread) = shell_with_thread("Terminal glyph test");
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Terminal")
        .click();
    steps(&mut harness, 2);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(meridian_server::terminal::TerminalSnapshot {
            thread_id: thread.id.clone(),
            session: 1,
            rows: 12,
            cols: 80,
            running: true,
            replay: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                "✓ output with unsupported glyphs\r\n$ ",
            ),
            sequence: 1,
        }),
    });
    steps(&mut harness, 2);
    harness.get_by_label("Live");
}

fn b64(text: &str) -> String {
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, text)
}

fn terminal_snapshot(
    thread: &Thread,
    session: u64,
    sequence: u64,
    replay: &str,
) -> meridian_server::terminal::TerminalSnapshot {
    meridian_server::terminal::TerminalSnapshot {
        thread_id: thread.id.clone(),
        session,
        rows: 24,
        cols: 80,
        running: true,
        replay: b64(replay),
        sequence,
    }
}

fn terminal_output(thread: &Thread, session: u64, sequence: u64, text: &str) -> ClientUpdate {
    ClientUpdate::Terminal(meridian_server::terminal::TerminalEvent::Output {
        thread_id: thread.id.clone(),
        session,
        sequence,
        data: b64(text),
    })
}

fn terminal_screen(harness: &Harness<'_, Shell>) -> String {
    let surface = harness.get_by_label("Terminal output").rect();
    let mut cells = harness
        .output()
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            Shape::Text(text)
                if surface.contains(text.pos) && text.galley.text().chars().count() <= 2 =>
            {
                Some((
                    text.pos.y.round() as i32,
                    text.pos.x.round() as i32,
                    text.galley.text().to_owned(),
                ))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    cells.sort();
    cells.dedup_by(|next, kept| next.0 == kept.0 && (next.1 - kept.1).abs() <= 1);
    let mut screen = String::new();
    let mut row = None;
    for (y, _, glyph) in cells {
        if row.is_some_and(|row| row != y) {
            screen.push('\n');
        }
        row = Some(y);
        screen.push_str(&glyph);
    }
    screen
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

fn open_terminal(harness: &mut Harness<'_, Shell>) {
    harness
        .get_by_role_and_label(Role::Button, "Terminal")
        .click();
    steps(harness, 2);
    harness.state_mut().take_commands();
}

fn terminal_inputs(commands: &[ClientCommand]) -> Vec<Vec<u8>> {
    commands
        .iter()
        .filter_map(|command| match command {
            ClientCommand::TerminalInput(input) => Some(
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &input.data)
                    .unwrap(),
            ),
            _ => None,
        })
        .collect()
}

fn key(harness: &mut Harness<'_, Shell>, key: egui::Key) {
    harness.event(egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    steps(harness, 1);
}

#[test]
fn reconnect_replaces_a_queued_terminal_sync_without_stealing_focus() {
    let (shell, _project, thread) = shell_with_thread("Terminal reconnect");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    let snapshot = |sequence| ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 7, sequence, "replay")),
    };
    harness.state_mut().apply(snapshot(1));
    steps(&mut harness, 2);
    harness
        .state_mut()
        .apply(ClientUpdate::TerminalSyncRequired);
    harness
        .state_mut()
        .apply(ClientUpdate::TerminalSyncRequired);
    harness.state_mut().apply(ClientUpdate::Disconnected);
    steps(&mut harness, 2);
    assert!(harness.get_by_label("Terminal output").is_focused());
    harness.event(egui::Event::Text("offline".into()));
    key(&mut harness, egui::Key::Enter);
    harness.get_by_role(Role::MultilineTextInput).click();
    steps(&mut harness, 2);
    assert!(harness.get_by_role(Role::MultilineTextInput).is_focused());
    harness.state_mut().apply(ClientUpdate::Connected);
    let commands = harness.state_mut().take_commands();
    assert!(terminal_inputs(&commands).is_empty());
    assert_eq!(commands.iter().filter(|command| matches!(command, ClientCommand::OpenTerminal(input) if input.thread_id == thread.id)).count(), 1);
    harness
        .state_mut()
        .apply(terminal_output(&thread, 7, 3, "-live"));
    harness.state_mut().apply(snapshot(2));
    steps(&mut harness, 2);
    assert!(harness.get_by_role(Role::MultilineTextInput).is_focused());
    assert_eq!(terminal_screen(&harness), "replay-live");
    assert!(
        !harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::OpenTerminal(_)))
    );
}

#[test]
fn terminal_output_that_races_the_open_reply_is_kept() {
    let (shell, _project, thread) = shell_with_thread("Terminal race test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    harness
        .state_mut()
        .apply(terminal_output(&thread, 7, 2, "-live"));
    harness
        .state_mut()
        .apply(terminal_output(&thread, 7, 1, "-dup"));
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 7, 1, "replay")),
    });
    steps(&mut harness, 2);
    assert_eq!(terminal_screen(&harness), "replay-live");
}

#[test]
fn a_reopened_terminal_ignores_the_previous_shells_output_and_exit() {
    let (shell, _project, thread) = shell_with_thread("Terminal reopen test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 2, 0, "new$ ")),
    });
    harness
        .state_mut()
        .apply(terminal_output(&thread, 1, 40, "old output"));
    harness.state_mut().apply(ClientUpdate::Terminal(
        meridian_server::terminal::TerminalEvent::Exit {
            thread_id: thread.id.clone(),
            session: 1,
            exit_code: Some(129),
            signal: None,
        },
    ));
    steps(&mut harness, 2);
    harness.get_by_label("Live");
    assert_eq!(terminal_screen(&harness), "new$");

    harness.event(egui::Event::Text("x".into()));
    steps(&mut harness, 1);
    assert_eq!(
        terminal_inputs(&harness.state_mut().take_commands()),
        vec![b"x".to_vec()]
    );
}

#[test]
fn tab_escape_and_arrows_reach_the_shell_and_keep_its_focus() {
    let (shell, _project, thread) = shell_with_thread("Terminal keys test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 1, 0, "$ ")),
    });
    steps(&mut harness, 1);
    for pressed in [
        egui::Key::Tab,
        egui::Key::Escape,
        egui::Key::ArrowUp,
        egui::Key::ArrowDown,
        egui::Key::ArrowLeft,
        egui::Key::ArrowRight,
    ] {
        key(&mut harness, pressed);
    }
    harness.event(egui::Event::Text("y".into()));
    steps(&mut harness, 1);
    assert_eq!(
        terminal_inputs(&harness.state_mut().take_commands()),
        [
            &b"\t"[..],
            b"\x1b",
            b"\x1b[A",
            b"\x1b[B",
            b"\x1b[D",
            b"\x1b[C",
            b"y"
        ]
        .map(<[u8]>::to_vec)
    );
}

#[test]
fn an_exited_shell_takes_no_input_or_resizes_but_still_scrolls() {
    let (shell, _project, thread) = shell_with_thread("Terminal exit test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    let history = (1..=200)
        .map(|line| format!("line-{line}\r\n"))
        .collect::<String>();
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 1, 0, &history)),
    });
    harness.state_mut().apply(ClientUpdate::Terminal(
        meridian_server::terminal::TerminalEvent::Exit {
            thread_id: thread.id.clone(),
            session: 1,
            exit_code: Some(0),
            signal: None,
        },
    ));
    steps(&mut harness, 2);
    harness.get_by_label("Exited");
    harness.state_mut().take_commands();

    harness.event(egui::Event::Text("ignored".into()));
    key(&mut harness, egui::Key::Enter);
    harness.set_size(egui::vec2(1100.0, 700.0));
    steps(&mut harness, 2);
    assert!(
        !harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(
                command,
                ClientCommand::TerminalInput(_) | ClientCommand::ResizeTerminal(_)
            )),
        "an exited shell has no process to write to or resize"
    );

    let surface = harness.get_by_label("Terminal output").rect();
    harness.event(egui::Event::PointerMoved(surface.center()));
    for _ in 0..30 {
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 4.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
        });
        steps(&mut harness, 1);
    }
    steps(&mut harness, 10);
    harness.get_by_label("Scrollback");
    assert!(!terminal_screen(&harness).contains("line-200"));
}

#[test]
fn the_terminal_button_reveals_a_terminal_hidden_behind_changed_files() {
    let (shell, _project, thread) = shell_with_thread("Terminal reveal test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 1, 0, "kept$ ")),
    });
    harness
        .get_by_role_and_label(Role::Button, "Changed files")
        .click();
    steps(&mut harness, 2);
    assert!(harness.query_by_label("Terminal output").is_none());

    harness
        .get_by_role_and_label(Role::Button, "Terminal")
        .click();
    steps(&mut harness, 2);
    assert!(
        !harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::CloseTerminal(_))),
        "showing a hidden terminal must not end its shell"
    );
    assert_eq!(terminal_screen(&harness), "kept$");
}

#[test]
fn output_lost_during_an_open_fetches_one_more_snapshot_instead_of_many() {
    let (shell, _project, thread) = shell_with_thread("Terminal overflow test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    let reopens = |commands: Vec<ClientCommand>| {
        commands
            .iter()
            .filter(|command| matches!(command, ClientCommand::OpenTerminal(_)))
            .count()
    };
    harness
        .state_mut()
        .apply(ClientUpdate::TerminalSyncRequired);
    harness
        .state_mut()
        .apply(ClientUpdate::TerminalSyncRequired);
    assert_eq!(reopens(harness.state_mut().take_commands()), 0);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 1, 5, "stale")),
    });
    assert_eq!(reopens(harness.state_mut().take_commands()), 1);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 1, 9, "current")),
    });
    assert_eq!(reopens(harness.state_mut().take_commands()), 0);
    steps(&mut harness, 2);
    assert_eq!(terminal_screen(&harness), "current");

    harness
        .state_mut()
        .apply(ClientUpdate::TerminalSyncRequired);
    harness
        .state_mut()
        .apply(ClientUpdate::TerminalSyncRequired);
    assert_eq!(reopens(harness.state_mut().take_commands()), 1);
}
