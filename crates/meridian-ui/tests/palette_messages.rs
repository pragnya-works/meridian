//! Searching what was said from the command palette.

use egui::Key;
use egui_kittest::Harness;
use meridian_core::domain::{
    MessageRole, Thread, ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, ThreadId, TurnItemId};
use meridian_store::{MessageMatch, MessageMatches};
use meridian_ui::client::ClientUpdate;
use meridian_ui::shell::Shell;
use serde_json::json;

mod support;

#[path = "support/palette.rs"]
mod driver;
use driver::{load, open, painted, press, rows, searches, type_text, window};
use support::now;

fn hit(thread: &Thread, excerpt: &str) -> MessageMatch {
    MessageMatch {
        thread_id: thread.id.clone(),
        message_id: MessageId::new(),
        role: MessageRole::User,
        excerpt: excerpt.to_owned(),
    }
}

fn answer(harness: &mut Harness<'_, Shell>, query: &str, matches: Vec<MessageMatch>) {
    harness.state_mut().apply(ClientUpdate::MessagesFound {
        query: query.to_owned(),
        result: Ok(MessageMatches {
            matches,
            more: false,
        }),
    });
    harness.run();
}

/// A transcript of `count` messages, the user's and the agent's in turn.
fn transcript(thread: &Thread, count: u32) -> (ThreadState, Vec<MessageId>) {
    let mut state = ThreadState {
        thread: Some(thread.clone()),
        ..ThreadState::default()
    };
    let mut messages = Vec::new();
    for index in 0..count {
        let message_id = MessageId::new();
        state.turn_items.push(TurnItem {
            id: TurnItemId::new(),
            thread_id: thread.id.clone(),
            run_id: None,
            parent_item_id: None,
            ordinal: index + 1,
            kind: if index % 2 == 0 {
                TurnItemKind::UserMessage
            } else {
                TurnItemKind::AssistantMessage
            },
            status: TurnItemStatus::Completed,
            title: None,
            text: Some(format!("remark {index:03}")),
            payload: Some(json!({ "message_id": message_id })),
            created_at: now(),
            updated_at: now(),
        });
        messages.push(message_id);
    }
    (state, messages)
}

/// Picks the hit on `message` of `thread` in the palette.
fn jump(harness: &mut Harness<'_, Shell>, thread: &Thread, message: &MessageId) {
    open(harness);
    type_text(harness, "remark");
    let found = MessageMatch {
        message_id: message.clone(),
        ..hit(thread, "remark")
    };
    answer(harness, "remark", vec![found]);
    // The hit is the last row.
    press(harness, Key::ArrowUp);
    press(harness, Key::Enter);
}

#[test]
fn messages_are_searched_one_query_at_a_time_and_the_newest_follows() {
    let (mut harness, threads) = window(&["Alpha", "Beta"]);
    open(&mut harness);
    assert_eq!(searches(&mut harness), Vec::<String>::new());
    type_text(&mut harness, "need");
    assert_eq!(searches(&mut harness), ["need"]);
    type_text(&mut harness, "le");
    harness.run();
    assert_eq!(searches(&mut harness), Vec::<String>::new());
    assert!(painted(&harness, "Searching messages…"));

    let matching = hit(&threads[1], "a needle in here");
    let other = hit(&threads[2], "we need more");
    answer(&mut harness, "need", vec![matching, other]);
    assert_eq!(searches(&mut harness), ["needle"]);
    // Until the newer answer, only what is seen to match is kept.
    assert_eq!(rows(&harness, "Alpha: You: a needle in here"), 1);
    assert_eq!(rows(&harness, "Beta: You: we need more"), 0);

    answer(&mut harness, "needle", vec![hit(&threads[2], "the needle")]);
    assert_eq!(rows(&harness, "Alpha: You: a needle in here"), 0);
    assert_eq!(rows(&harness, "Beta: You: the needle"), 1);
    assert!(!painted(&harness, "Searching messages…"));
    harness.run();
    assert_eq!(searches(&mut harness), Vec::<String>::new());
}

#[test]
fn an_answer_to_nothing_asked_and_hits_in_unknown_threads_are_not_listed() {
    let (mut harness, threads) = window(&["Alpha"]);
    open(&mut harness);
    type_text(&mut harness, "needle");
    answer(&mut harness, "haystack", vec![hit(&threads[1], "needle")]);
    assert_eq!(rows(&harness, "Alpha: You: needle"), 0);
    assert!(painted(&harness, "Searching messages…"));

    let mut gone = threads[1].clone();
    gone.id = ThreadId::new();
    answer(&mut harness, "needle", vec![hit(&gone, "needle")]);
    assert!(painted(&harness, "No matches"));
}

#[test]
fn a_thread_listed_for_its_title_is_not_listed_again_for_a_message() {
    let (mut harness, threads) = window(&["Needle work"]);
    open(&mut harness);
    type_text(&mut harness, "needle");
    answer(
        &mut harness,
        "needle",
        vec![hit(&threads[1], "needle work")],
    );
    assert_eq!(rows(&harness, "Needle work, Meridian"), 1);
    assert_eq!(rows(&harness, "Needle work: You: needle work"), 0);
}

#[test]
fn a_lost_connection_is_said_and_the_search_sent_again_when_it_is_back() {
    let (mut harness, threads) = window(&["Alpha"]);
    open(&mut harness);
    type_text(&mut harness, "needle");
    assert_eq!(searches(&mut harness), ["needle"]);
    harness.state_mut().apply(ClientUpdate::Disconnected);
    harness.run();
    assert!(painted(&harness, "once Meridian reconnects"));
    assert_eq!(searches(&mut harness), Vec::<String>::new());

    harness.state_mut().apply(ClientUpdate::Connected);
    harness
        .state_mut()
        .apply(ClientUpdate::Threads(threads.clone()));
    harness.run();
    assert_eq!(searches(&mut harness), ["needle"]);
    answer(&mut harness, "needle", vec![hit(&threads[1], "needle")]);
    assert_eq!(rows(&harness, "Alpha: You: needle"), 1);
}

#[test]
fn a_failed_search_is_said_once_and_the_next_query_is_searched() {
    let (mut harness, _) = window(&["Alpha"]);
    open(&mut harness);
    type_text(&mut harness, "needle");
    assert_eq!(searches(&mut harness), ["needle"]);
    harness.state_mut().apply(ClientUpdate::MessagesFound {
        query: "needle".to_owned(),
        result: Err("database is locked".to_owned()),
    });
    harness.run();
    assert!(painted(
        &harness,
        "Couldn't search messages: database is locked"
    ));
    harness.run();
    assert_eq!(searches(&mut harness), Vec::<String>::new());
    type_text(&mut harness, "s");
    assert_eq!(searches(&mut harness), ["needles"]);
}

#[test]
fn a_long_or_pasted_query_is_cut_to_what_the_server_takes() {
    let (mut harness, _) = window(&[]);
    open(&mut harness);
    harness.event(egui::Event::Paste(format!(
        "two\nlines {}",
        "é".repeat(600)
    )));
    harness.run();
    let sent = searches(&mut harness);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].len() <= 256, "{}", sent[0].len());
    assert!(sent[0].starts_with("two lines é"), "{}", sent[0]);
}

#[test]
fn a_message_result_brings_that_message_into_view() {
    let (mut harness, threads) = window(&["Long talk"]);
    let (state, messages) = transcript(&threads[1], 120);
    for at in [6, 61, 0, 119] {
        jump(&mut harness, &threads[1], &messages[at]);
        if at == 6 {
            load(&mut harness, state.clone());
        }
        // Whatever settles afterwards must not pull the view back.
        for _ in 0..5 {
            harness.step();
        }
        assert!(
            painted(&harness, &format!("remark {at:03}")),
            "message {at} is not in view"
        );
    }
}

#[test]
fn without_a_result_a_thread_opens_at_its_end() {
    let (mut harness, threads) = window(&["Long talk"]);
    let (state, messages) = transcript(&threads[1], 120);
    jump(&mut harness, &threads[1], &messages[3]);
    // The thread is left before it arrives, and then opened by its title.
    open(&mut harness);
    type_text(&mut harness, "open thread");
    press(&mut harness, Key::Enter);
    harness.state_mut().take_commands();
    open(&mut harness);
    type_text(&mut harness, "long talk");
    press(&mut harness, Key::Enter);
    load(&mut harness, state);
    assert!(painted(&harness, "remark 119"));
    assert!(!painted(&harness, "remark 003"));
}
