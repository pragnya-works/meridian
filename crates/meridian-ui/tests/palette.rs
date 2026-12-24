//! The command palette, driven through the window as a user drives it.

use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{Thread, ThreadState};
use meridian_core::ids::{EventId, ThreadId};
use meridian_core::orchestration::{DomainEvent, DomainEventKind};
use meridian_server::terminal::TerminalSnapshot;
use meridian_store::StoredEvent;
use meridian_ui::client::ClientCommand;
use meridian_ui::client::ClientUpdate;
use meridian_ui::shell::Shell;
use meridian_ui::theme::Motion;

mod support;
use support::{now, project, shell_with_thread, thread};

#[path = "support/palette.rs"]
mod driver;
use driver::{command, harness_of, load, open, painted, press, rows, searches, type_text, window};

fn settings_are_open(harness: &egui_kittest::Harness<'_, Shell>) -> bool {
    rows(harness, "Dark") > 0
}

fn selected(harness: &egui_kittest::Harness<'_, Shell>) -> Option<ThreadId> {
    harness.state().model.selected_thread.clone()
}

fn deleted(thread: &Thread) -> ClientUpdate {
    ClientUpdate::Events(vec![StoredEvent {
        sequence: 9,
        event: DomainEvent {
            id: EventId::new(),
            thread_id: thread.id.clone(),
            run_id: None,
            occurred_at: now(),
            kind: DomainEventKind::ThreadDeleted,
        },
    }])
}

#[test]
fn the_shortcut_opens_the_palette_and_closes_it_as_do_escape_and_a_click_outside() {
    let (mut harness, _) = window(&["Other"]);
    assert!(!painted(&harness, "Recent threads"));

    open(&mut harness);
    assert!(painted(&harness, "Recent threads"));
    command(&mut harness, Key::K);
    assert!(!painted(&harness, "Recent threads"));

    open(&mut harness);
    press(&mut harness, Key::Escape);
    assert!(!painted(&harness, "Recent threads"));

    open(&mut harness);
    let corner = egui::pos2(1260.0, 800.0);
    harness.hover_at(corner);
    harness.drag_at(corner);
    harness.drop_at(corner);
    harness.run();
    assert!(!painted(&harness, "Recent threads"));
}

#[test]
fn keys_go_to_the_palette_and_the_composer_gets_them_back() {
    let (mut harness, _) = window(&[]);
    let composer = harness.get_by_role(Role::MultilineTextInput);
    composer.focus();
    harness.run();
    type_text(&mut harness, "half a thought");

    open(&mut harness);
    type_text(&mut harness, "zzz nothing");
    press(&mut harness, Key::Enter);
    press(&mut harness, Key::ArrowUp);
    command(&mut harness, Key::Enter);
    assert_eq!(harness.state().composer_text(), Some("half a thought"));
    let sent = harness.state_mut().take_commands();
    assert!(
        sent.iter()
            .all(|command| matches!(command, ClientCommand::SearchMessages { .. })),
        "{sent:?}"
    );

    press(&mut harness, Key::Escape);
    type_text(&mut harness, " finished");
    assert_eq!(
        harness.state().composer_text(),
        Some("half a thought finished")
    );
}

#[test]
fn a_thread_is_found_by_its_title_in_either_case_and_opened() {
    let (mut harness, threads) = window(&["Fix the Login page", "Unrelated"]);
    open(&mut harness);
    type_text(&mut harness, "login FIX");
    assert_eq!(rows(&harness, "Fix the Login page, Meridian"), 1);
    assert_eq!(rows(&harness, "Unrelated, Meridian"), 0);
    press(&mut harness, Key::Enter);
    assert_eq!(selected(&harness), Some(threads[1].id.clone()));
    assert!(!painted(&harness, "Actions"));
    load(
        &mut harness,
        ThreadState {
            thread: Some(threads[1].clone()),
            ..ThreadState::default()
        },
    );
    type_text(&mut harness, "ready");
    assert_eq!(harness.state().composer_text(), Some("ready"));
}

#[test]
fn arrows_move_through_the_rows_and_wrap_at_both_ends() {
    let (mut harness, threads) = window(&["Newest", "Older", "Oldest"]);
    // Up from the first row is the last one.
    open(&mut harness);
    press(&mut harness, Key::ArrowUp);
    press(&mut harness, Key::Enter);
    assert_eq!(selected(&harness), Some(threads[3].id.clone()));

    // Five actions come before the recent threads, and the selected thread
    // is not among them.
    open(&mut harness);
    for _ in 0..5 {
        press(&mut harness, Key::ArrowDown);
    }
    press(&mut harness, Key::Enter);
    assert_eq!(selected(&harness), Some(threads[0].id.clone()));

    // All the way around is back at the first row, a new thread.
    open(&mut harness);
    for _ in 0..8 {
        press(&mut harness, Key::ArrowDown);
    }
    press(&mut harness, Key::Enter);
    assert_eq!(selected(&harness), None);
}

#[test]
fn the_highlight_stays_on_its_thread_while_the_list_reorders() {
    let (mut harness, mut threads) = window(&["First", "Second", "Third"]);
    open(&mut harness);
    type_text(&mut harness, "ir");
    // "First" then "Third"; move to "Third".
    press(&mut harness, Key::ArrowDown);
    threads[3].updated_at = now() + chrono::TimeDelta::hours(1);
    harness
        .state_mut()
        .apply(ClientUpdate::Threads(threads.clone()));
    harness.run();
    press(&mut harness, Key::Enter);
    assert_eq!(selected(&harness), Some(threads[3].id.clone()));
}

#[test]
fn a_thread_deleted_while_listed_is_not_opened() {
    let (mut harness, mut threads) = window(&["Doomed", "Survivor"]);
    open(&mut harness);
    type_text(&mut harness, "o");
    // "Open thread" comes first; move to "Doomed".
    press(&mut harness, Key::ArrowDown);
    let doomed = threads.remove(1);
    harness.state_mut().apply(deleted(&doomed));
    harness.run();
    assert_eq!(rows(&harness, "Doomed, Meridian"), 0);
    press(&mut harness, Key::Enter);
    assert_ne!(selected(&harness), Some(doomed.id));
}

#[test]
fn an_angle_bracket_lists_actions_only_and_searches_nothing() {
    let (mut harness, _) = window(&["Settings work"]);
    open(&mut harness);
    type_text(&mut harness, ">");
    assert!(painted(&harness, "Actions"));
    assert_eq!(rows(&harness, "Settings work, Meridian"), 0);
    type_text(&mut harness, " sett");
    assert_eq!(searches(&mut harness), Vec::<String>::new());
    press(&mut harness, Key::Enter);
    assert!(!painted(&harness, "Actions"));
    assert!(settings_are_open(&harness));
}

#[test]
fn an_actions_shortcut_works_inside_the_palette_and_closes_it() {
    let (mut harness, _) = window(&[]);
    open(&mut harness);
    command(&mut harness, Key::B);
    assert!(!painted(&harness, "Actions"));
    assert!(harness.state().appearance().sidebar_collapsed);

    open(&mut harness);
    command(&mut harness, Key::N);
    assert!(!painted(&harness, "Actions"));
    assert_eq!(selected(&harness), None);

    open(&mut harness);
    command(&mut harness, Key::Comma);
    assert!(!painted(&harness, "Actions"));
    assert!(settings_are_open(&harness));
}

#[test]
fn another_dialog_keeps_the_window_from_the_palette() {
    let (mut harness, _) = window(&[]);
    command(&mut harness, Key::Comma);
    assert!(settings_are_open(&harness));
    command(&mut harness, Key::K);
    assert!(!painted(&harness, "Actions"));
    assert!(settings_are_open(&harness));
}

#[test]
fn the_sidebar_row_opens_the_palette() {
    let (mut harness, _) = window(&[]);
    harness
        .get_by_role_and_label(Role::Button, "Search")
        .click();
    harness.run();
    assert!(painted(&harness, "Actions"));
    type_text(&mut harness, "open th");
    assert_eq!(rows(&harness, "Open thread, Meridian"), 1);
}

#[test]
fn an_archived_thread_is_found_marked_and_opened() {
    let (mut harness, mut threads) = window(&["Old work"]);
    threads[1].archived_at = Some(now());
    harness
        .state_mut()
        .apply(ClientUpdate::Threads(threads.clone()));
    harness.run();
    open(&mut harness);
    // Archived threads are not listed as recent.
    assert_eq!(rows(&harness, "Old work, Meridian · Archived"), 0);
    type_text(&mut harness, "old");
    assert_eq!(rows(&harness, "Old work, Meridian · Archived"), 1);
    press(&mut harness, Key::Enter);
    assert_eq!(selected(&harness), Some(threads[1].id.clone()));
}

#[test]
fn a_window_without_projects_offers_no_new_thread() {
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    let mut harness = harness_of(shell, egui::vec2(1280.0, 820.0));
    command(&mut harness, Key::K);
    assert!(painted(&harness, "Actions"));
    assert_eq!(rows(&harness, "New thread"), 1);
    assert_eq!(rows(&harness, "Open folder"), 1);
}

#[test]
fn a_project_name_starts_a_thread_in_it() {
    let (mut harness, threads) = window(&[]);
    let mut other = project();
    other.title = "Website".to_owned();
    let mut projects = harness.state().model.projects.clone();
    projects.push(other.clone());
    harness.state_mut().apply(ClientUpdate::Projects(projects));
    harness.run();
    open(&mut harness);
    type_text(&mut harness, "websi");
    press(&mut harness, Key::Enter);
    assert_eq!(selected(&harness), None);
    assert_eq!(harness.state().model.selected_project, Some(other.id));
    drop(threads);
}

#[test]
fn every_row_can_be_reached_in_the_smallest_window() {
    let titles = (0..30).map(|index| format!("Task number {index:02}"));
    let titles = titles.collect::<Vec<_>>();
    let titles = titles.iter().map(String::as_str).collect::<Vec<_>>();
    let (shell, project, open_thread) = shell_with_thread("Open thread");
    let mut shell = shell.with_motion(Motion::Reduced);
    let mut threads = vec![open_thread];
    for (index, title) in titles.iter().enumerate() {
        let mut other = thread(&project.id, title, "replay");
        other.updated_at = now() - chrono::TimeDelta::minutes(index as i64 + 1);
        threads.push(other);
    }
    shell.apply(ClientUpdate::Threads(threads.clone()));
    let mut harness = harness_of(shell, egui::vec2(860.0, 560.0));
    open(&mut harness);
    type_text(&mut harness, "task");
    // At most twenty threads are listed.
    for index in 0..20 {
        assert!(
            painted(&harness, &format!("Task number {index:02}")) || index > 0,
            "the first row is not in view"
        );
        press(&mut harness, Key::ArrowDown);
    }
    // Wrapped round to the first, with its heading.
    assert!(painted(&harness, "Threads"));
    press(&mut harness, Key::ArrowUp);
    press(&mut harness, Key::Enter);
    assert_eq!(selected(&harness), Some(threads[20].id.clone()));
}

#[test]
fn a_pointer_at_rest_does_not_take_the_highlight_from_the_keyboard() {
    let (mut harness, threads) = window(&["Alpha one", "Alpha two"]);
    open(&mut harness);
    // Where "Alpha two" comes to be once the query is typed.
    type_text(&mut harness, "alpha");
    let second = harness
        .get_by_role_and_label(Role::Button, "Alpha two, Meridian")
        .rect()
        .center();
    press(&mut harness, Key::Escape);

    harness.hover_at(second);
    harness.run();
    open(&mut harness);
    type_text(&mut harness, "alpha");
    press(&mut harness, Key::Enter);
    assert_eq!(selected(&harness), Some(threads[1].id.clone()));

    // A pointer that moves does take it.
    open(&mut harness);
    type_text(&mut harness, "alpha");
    harness.hover_at(second);
    harness.step();
    harness.hover_at(second + egui::vec2(2.0, 0.0));
    harness.run();
    press(&mut harness, Key::Enter);
    assert_eq!(selected(&harness), Some(threads[2].id.clone()));
}

#[test]
fn a_click_on_a_row_picks_it() {
    let (mut harness, threads) = window(&["Alpha", "Beta"]);
    open(&mut harness);
    harness
        .get_by_role_and_label(Role::Button, "Beta, Meridian")
        .click();
    harness.run();
    assert_eq!(selected(&harness), Some(threads[2].id.clone()));
    assert!(!painted(&harness, "Actions"));
}

#[test]
fn a_thread_of_a_collapsed_project_is_shown_in_the_sidebar_once_opened() {
    let (mut harness, _) = window(&["Alpha"]);
    harness
        .get_by_role_and_label(Role::Button, "Meridian")
        .click();
    harness.run();
    assert_eq!(rows(&harness, "Alpha"), 0);
    open(&mut harness);
    type_text(&mut harness, "alpha");
    press(&mut harness, Key::Enter);
    assert_eq!(rows(&harness, "Alpha"), 1);
}

#[test]
fn a_terminal_keeps_the_key_that_is_its_own() {
    let (mut harness, threads) = window(&[]);
    harness
        .get_by_role_and_label(Role::Button, "Terminal")
        .click();
    for _ in 0..2 {
        harness.step();
    }
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: threads[0].id.clone(),
        result: Ok(TerminalSnapshot {
            thread_id: threads[0].id.clone(),
            session: 1,
            rows: 24,
            cols: 80,
            running: true,
            replay: String::new(),
            sequence: 0,
        }),
    });
    for _ in 0..3 {
        harness.step();
    }
    harness.state_mut().take_commands();
    // What a keyboard sends off macOS: the command key there is Control.
    let held = Modifiers::CTRL.plus(Modifiers::COMMAND);
    harness.key_press_modifiers(held, Key::K);
    for _ in 0..3 {
        harness.step();
    }
    let typed = harness
        .state_mut()
        .take_commands()
        .into_iter()
        .any(|command| matches!(command, ClientCommand::TerminalInput(_)));
    // On macOS ⌘K is not the shell's, so the palette opens over it.
    let mac = harness.ctx.os().is_mac();
    assert_eq!(painted(&harness, "Actions"), mac);
    assert_eq!(typed, !mac);
}
