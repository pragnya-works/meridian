use super::desktop::Desktop;
use super::{LiveDesktop, live_desktop};
use egui_kittest::kittest::Queryable;
use std::time::{Duration, Instant};

fn terminal_screen(desktop: &Desktop) -> String {
    let Some(surface) = desktop.window.query_by_label("Terminal output") else {
        return String::new();
    };
    let surface = surface.rect();
    let mut cells = desktop
        .window
        .output()
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text)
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
}

pub(super) fn terminal_key(desktop: &mut Desktop, key: egui::Key) {
    desktop.window.event(egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    desktop.draw();
}

pub(super) fn terminal_type(desktop: &mut Desktop, text: &str) {
    desktop.window.event(egui::Event::Text(text.to_owned()));
    desktop.draw();
}

pub(super) fn open_live_terminal(desktop: &mut Desktop) {
    desktop.click("Terminal");
    desktop.wait_until("a live shell prompt", |desktop| {
        desktop.window.query_by_label("Live").is_some()
            && !terminal_screen(desktop).trim().is_empty()
    });
}

pub(super) fn wait_for_terminal_text(desktop: &mut Desktop, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !terminal_screen(desktop).contains(needle) {
        let update = desktop
            .client
            .updates
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|_| {
                panic!(
                    "timed out waiting for {needle:?} in the terminal; screen:\n{}",
                    terminal_screen(desktop)
                )
            });
        desktop.window.state_mut().apply(update);
        desktop.draw();
    }
}

#[test]
fn the_terminal_runs_a_real_shell_with_completion_history_and_focus_kept() {
    let LiveDesktop {
        _data,
        runtime: _runtime,
        server,
        mut desktop,
        alpha,
        ..
    } = live_desktop();
    std::fs::write(
        _data.path().join("completion-target-file.txt"),
        "completed-through-tab\n",
    )
    .unwrap();
    desktop.open("Alpha thread", &alpha);
    open_live_terminal(&mut desktop);

    terminal_type(&mut desktop, "cat completion-tar");
    terminal_key(&mut desktop, egui::Key::Tab);
    terminal_key(&mut desktop, egui::Key::Enter);
    wait_for_terminal_text(&mut desktop, "completed-through-tab");

    terminal_type(&mut desktop, "printf 'history-%s\\n' recalled");
    terminal_key(&mut desktop, egui::Key::Enter);
    wait_for_terminal_text(&mut desktop, "history-recalled");
    terminal_key(&mut desktop, egui::Key::ArrowUp);
    terminal_key(&mut desktop, egui::Key::Enter);
    desktop.wait_until("the recalled command's second run", |desktop| {
        terminal_screen(desktop).matches("history-recalled").count() == 2
    });

    terminal_type(&mut desktop, "exit");
    terminal_key(&mut desktop, egui::Key::Enter);
    desktop.wait_until("the shell to report its exit", |desktop| {
        desktop.window.query_by_label("Exited").is_some()
    });
    drop(desktop);
    _runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn a_reopened_terminal_stays_live_after_the_closed_shell_reports_its_exit() {
    use meridian_server::terminal::TerminalEvent;
    use meridian_ui::client::ClientUpdate;

    let LiveDesktop {
        _data,
        runtime,
        server,
        mut desktop,
        alpha,
        ..
    } = live_desktop();
    desktop.open("Alpha thread", &alpha);
    open_live_terminal(&mut desktop);

    desktop.click("Close terminal");
    desktop.click("Terminal");
    let mut opened = None;
    let mut old_exit = None;
    while opened.is_none() || old_exit.is_none() {
        let update = desktop.next_update("the new terminal and the old shell's exit");
        match &update {
            ClientUpdate::TerminalOpened {
                result: Ok(snapshot),
                ..
            } => opened = Some(snapshot.session),
            ClientUpdate::Terminal(TerminalEvent::Exit { session, .. }) => {
                old_exit = Some(*session);
            }
            _ => {}
        }
        desktop.window.state_mut().apply(update);
        desktop.draw();
    }
    assert_ne!(opened, old_exit, "the exit came from the closed shell");
    desktop.window.get_by_label("Live");
    terminal_type(&mut desktop, "printf 'fresh-%s\\n' shell");
    terminal_key(&mut desktop, egui::Key::Enter);
    wait_for_terminal_text(&mut desktop, "fresh-shell");
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn a_terminal_flood_stays_bounded_and_the_view_resyncs_to_the_end() {
    use meridian_server::terminal::TerminalEvent;
    use meridian_ui::client::ClientUpdate;

    let LiveDesktop {
        _data,
        runtime,
        orchestration,
        server,
        mut desktop,
        alpha,
        ..
    } = live_desktop();
    desktop.open("Alpha thread", &alpha);
    open_live_terminal(&mut desktop);

    const OVERFLOW_CHUNKS: u64 = 4096;
    const OVERFLOW_BYTES: u64 = 48 * 1024 * 1024;
    let mut server_side = orchestration.terminal_events();
    terminal_type(&mut desktop, "yes flood-line");
    terminal_key(&mut desktop, egui::Key::Enter);
    runtime.block_on(async {
        let (mut chunks, mut bytes, mut chunk_bytes) = (0, 0, 0);
        tokio::time::timeout(Duration::from_secs(60), async {
            while chunks < OVERFLOW_CHUNKS || bytes < OVERFLOW_BYTES {
                match server_side.recv().await {
                    Ok(TerminalEvent::Output { data, .. }) => {
                        chunk_bytes = data.len() as u64;
                        chunks += 1;
                        bytes += chunk_bytes;
                    }
                    Ok(TerminalEvent::Exit { .. }) => panic!("the shell exited"),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        chunks += skipped;
                        bytes += skipped * chunk_bytes;
                    }
                    Err(error) => panic!("terminal events closed: {error}"),
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("only {chunks} chunks, {bytes} bytes of flood output"));
    });
    let stop = |text: &str| {
        use base64::Engine as _;
        orchestration
            .terminal_input(meridian_server::terminal::TerminalInput {
                thread_id: alpha.clone(),
                data: base64::engine::general_purpose::STANDARD.encode(text),
            })
            .unwrap();
    };
    stop("\x03");
    stop("printf 'flood-%s\\n' finished\n");

    let mut resynced = false;
    let deadline = Instant::now() + Duration::from_secs(60);
    while !terminal_screen(&desktop).contains("flood-finished") {
        let update = desktop
            .client
            .updates
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the view to reach the end of the flood");
        resynced |= matches!(update, ClientUpdate::TerminalSyncRequired);
        desktop.window.state_mut().apply(update);
        while let Ok(update) = desktop.client.updates.try_recv() {
            resynced |= matches!(update, ClientUpdate::TerminalSyncRequired);
            desktop.window.state_mut().apply(update);
        }
        desktop.draw();
    }
    assert!(
        resynced,
        "the client kept up with the whole flood, so this never tested overflow"
    );
    desktop.window.get_by_label("Live");
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}
