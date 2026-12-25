use super::driver::{
    answer, harness_of, hit, open, painted, press, rows, searches, settle, type_text, window,
};
use super::selected;
use super::support::{now, shell_with_thread, thread};
use egui::Key;
use meridian_core::domain::MessageRole;
use meridian_store::MessageMatches;
use meridian_ui::client::ClientUpdate;
use meridian_ui::theme::Motion;

#[test]
fn a_title_comes_before_a_branch_and_an_archived_thread_last() {
    let (mut harness, mut threads) = window(&["On a branch", "Lexer old", "Lexer older"]);
    threads[1].branch = Some("fix/lexer".to_owned());
    threads[2].archived_at = Some(now());
    harness
        .state_mut()
        .apply(ClientUpdate::Threads(threads.clone()));
    for (downs, expected) in [(0, 3), (1, 1), (2, 2)] {
        open(&mut harness);
        type_text(&mut harness, "lexer");
        for _ in 0..downs {
            press(&mut harness, Key::ArrowDown);
        }
        press(&mut harness, Key::Enter);
        assert_eq!(selected(&harness), Some(threads[expected].id.clone()));
    }
}

#[test]
fn a_thread_found_by_its_branch_still_lists_its_messages() {
    let (mut harness, mut threads) = window(&["On a branch"]);
    threads[1].branch = Some("fix/lexer".to_owned());
    harness
        .state_mut()
        .apply(ClientUpdate::Threads(threads.clone()));
    open(&mut harness);
    type_text(&mut harness, "lexer");
    let matches = vec![
        hit(&threads[1], MessageRole::User, "the lexer"),
        hit(&threads[1], MessageRole::Assistant, "a lexer"),
    ];
    answer(&mut harness, "lexer", matches);
    assert_eq!(rows(&harness, "On a branch, Meridian"), 1);
    assert_eq!(rows(&harness, "On a branch: You: the lexer"), 1);
    assert_eq!(rows(&harness, "On a branch: a lexer"), 1);
}

#[test]
fn an_answer_says_there_is_more_and_an_old_one_says_nothing() {
    let (mut harness, threads) = window(&["Alpha"]);
    let more = "More threads have matches";
    open(&mut harness);
    type_text(&mut harness, "need");
    let first = MessageMatches {
        matches: vec![hit(&threads[1], MessageRole::User, "needle")],
        more: true,
    };
    settle(&mut harness, "need", Ok(first));
    assert!(painted(&harness, more));
    type_text(&mut harness, "le");
    assert!(!painted(&harness, more) && painted(&harness, "Searching messages…"));
    assert_eq!(searches(&mut harness), ["need", "needle"]);

    settle(&mut harness, "needle", Err("out of reach".to_owned()));
    assert!(painted(&harness, "out of reach"));
    type_text(&mut harness, "s");
    assert!(!painted(&harness, "out of reach") && painted(&harness, "Searching messages…"));
}

#[test]
fn only_sections_with_rows_have_a_heading() {
    let (mut harness, _) = window(&["Alpha"]);
    open(&mut harness);
    type_text(&mut harness, "alpha");
    assert!(painted(&harness, "Threads"));
    for empty in ["Actions", "Messages"] {
        assert!(!painted(&harness, empty), "{empty}");
    }
}

#[test]
fn the_open_thread_and_archived_ones_are_not_recent() {
    let (shell, project, current) = shell_with_thread("Current work");
    let mut shell = shell.with_motion(Motion::Reduced);
    let kept = thread(&project.id, "Kept work", "replay");
    let mut gone = thread(&project.id, "Gone work", "replay");
    gone.archived_at = Some(now());
    shell.apply(ClientUpdate::Threads(vec![current, kept, gone]));
    let mut harness = harness_of(shell, egui::vec2(1280.0, 820.0));
    open(&mut harness);
    assert_eq!(rows(&harness, "Kept work, Meridian"), 1);
    assert_eq!(rows(&harness, "Current work, Meridian"), 0);
    assert_eq!(rows(&harness, "Gone work, Meridian · Archived"), 0);
}
