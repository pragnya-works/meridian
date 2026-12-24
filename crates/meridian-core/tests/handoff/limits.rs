use super::Thread;
use meridian_core::domain::{Attachment, ContextUsage, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{CommandId, MessageId, RunId, TurnItemId};
use meridian_core::orchestration::{OrchestrationCommand, TerminalRunStatus};

impl Thread {
    fn item(
        &mut self,
        run_id: &RunId,
        kind: TurnItemKind,
        status: TurnItemStatus,
        title: Option<&str>,
        text: Option<&str>,
    ) {
        self.apply(OrchestrationCommand::ProviderTurnItemUpdate {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            item_id: TurnItemId::new(),
            parent_item_id: None,
            kind,
            status,
            title: title.map(str::to_owned),
            text: text.map(str::to_owned),
            payload: None,
            append_text: false,
        });
    }

    fn history_after(&mut self) -> String {
        let next = self.send("next");
        self.continuation(&next).history.unwrap()
    }
}

fn history_size(window: Option<u64>) -> usize {
    let mut thread = Thread::new();
    for turn in 0..400 {
        let run = thread.send(&format!("{turn} {}", "x".repeat(500)));
        thread.start(&run);
        thread.finish(&run, TerminalRunStatus::Completed);
    }
    let next = thread.send("next");
    if window.is_some() {
        thread.apply(OrchestrationCommand::ProviderContextUsage {
            command_id: CommandId::new(),
            thread_id: thread.id.clone(),
            run_id: next.clone(),
            provider_instance_id: "devin".into(),
            usage: ContextUsage::new(1, window),
        });
    }
    thread.continuation(&next).history.unwrap().len()
}

#[test]
fn the_record_is_sized_from_the_agents_window() {
    for (window, budget) in [
        (None, 64 * 1024),
        (Some(1_000), 16 * 1024),
        (Some(40_000), 40_000),
        (Some(1_000_000), 96 * 1024),
    ] {
        let size = history_size(window);
        assert!(
            (budget - 1024..budget + 1024).contains(&size),
            "{window:?}: {size}"
        );
    }
}

#[test]
fn only_the_newest_tool_calls_keep_long_output() {
    let mut thread = Thread::new();
    let run = thread.send("work");
    thread.start(&run);
    let body = "y".repeat(5000);
    for call in 0..26 {
        thread.item(
            &run,
            TurnItemKind::ToolCall,
            TurnItemStatus::Completed,
            Some(&format!("call {call};")),
            Some(&format!("START{call};{body}END{call};")),
        );
        thread.says(&run, "ok");
    }
    thread.finish(&run, TerminalRunStatus::Completed);
    let history = thread.history_after();
    let output = |call: usize| {
        let from = history.find(&format!("START{call};")).unwrap();
        let end = format!("END{call};");
        let to = history.find(&end).unwrap() + end.len();
        &history[from..to]
    };
    for (call, cap) in [(0, 200), (1, 200), (2, 1200), (25, 1200)] {
        let kept = output(call).len();
        assert!((cap - 4..=cap + 8).contains(&kept), "call {call}: {kept}");
        let (head, tail) = output(call).split_once(" […] ").unwrap();
        assert!(tail.len() > head.len(), "the end gets the larger share");
    }
}

#[test]
fn each_turn_is_labelled_where_it_ended() {
    let mut thread = Thread::new();
    for (text, status) in [
        ("one", TerminalRunStatus::Cancelled),
        ("two", TerminalRunStatus::Failed),
        ("three", TerminalRunStatus::Completed),
    ] {
        let run = thread.send(text);
        thread.start(&run);
        thread.says(&run, &format!("answer {text}"));
        thread.finish(&run, status);
    }
    let history = thread.history_after();
    let order = [
        "User: one",
        "You: answer one",
        "was cancelled before",
        "User: two",
        "You: answer two",
        "[This turn failed before",
        "User: three",
        "You: answer three",
    ];
    let at = order.map(|part| history.find(part).unwrap_or_else(|| panic!("{part}")));
    assert!(at.is_sorted(), "{history}");
    assert_eq!(history.matches("[This turn").count(), 2, "{history}");
}

#[test]
fn empty_items_say_nothing_and_failures_are_marked() {
    let mut thread = Thread::new();
    let run = thread.send("work");
    thread.start(&run);
    let mut add = |kind, status, title, text| thread.item(&run, kind, status, title, text);
    let done = TurnItemStatus::Completed;
    add(TurnItemKind::Plan, done.clone(), None, Some(""));
    add(TurnItemKind::Error, done.clone(), None, None);
    add(
        TurnItemKind::Error,
        done.clone(),
        Some("only a title"),
        None,
    );
    add(TurnItemKind::Error, done.clone(), None, Some("only text"));
    add(TurnItemKind::Plan, done.clone(), None, Some("step one"));
    add(TurnItemKind::Reasoning, done.clone(), None, Some("private"));
    add(
        TurnItemKind::ToolCall,
        TurnItemStatus::Failed,
        Some("broke"),
        None,
    );
    add(TurnItemKind::CommandOutput, done, Some("printed"), Some(""));
    thread.says(&run, "");
    thread.finish(&run, TerminalRunStatus::Completed);
    let history = thread.history_after();
    for expected in [
        "Error: only a title",
        "only text",
        "Your plan:\nstep one",
        "Tool call (failed): broke",
        "Tool call: printed",
    ] {
        assert!(history.contains(expected), "{expected:?} in {history}");
    }
    for absent in ["You:", "private", "output:"] {
        assert!(!history.contains(absent), "{absent:?} in {history}");
    }
    assert_eq!(history.matches("Your plan").count(), 1, "{history}");
    assert_eq!(history.matches("Error:").count(), 2, "{history}");
}

#[test]
fn each_message_names_its_own_files() {
    let mut thread = Thread::new();
    for name in ["first.txt", "second.txt"] {
        thread.apply(OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: thread.id.clone(),
            message_id: MessageId::new(),
            text: format!("see {name}"),
            attachments: vec![Attachment {
                name: name.into(),
                media_type: "text/plain".into(),
                size: 1,
                sha256: String::new(),
            }],
            output_schema: None,
        });
        let run = thread.state.runs.last().unwrap().id.clone();
        thread.start(&run);
        thread.finish(&run, TerminalRunStatus::Completed);
    }
    let history = thread.history_after();
    for expected in [
        "see first.txt\nAttached: \"first.txt\"",
        "see second.txt\nAttached: \"second.txt\"",
    ] {
        assert!(history.contains(expected), "{expected:?} in {history}");
    }
    assert!(!history.contains("User: next"));
}

impl Thread {
    fn history_within(&mut self, window: u64) -> String {
        let next = self.send("next");
        self.apply(OrchestrationCommand::ProviderContextUsage {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: next.clone(),
            provider_instance_id: "devin".into(),
            usage: ContextUsage::new(1, Some(window)),
        });
        self.continuation(&next).history.unwrap()
    }

    fn completed(&mut self, text: &str) -> RunId {
        let run = self.send(text);
        self.start(&run);
        self.finish(&run, TerminalRunStatus::Completed);
        run
    }
}

fn entries_of(history: &str) -> &str {
    let from = history.find("\n\n").unwrap() + 2;
    &history[from..history.rfind('\n').unwrap()]
}

#[test]
fn what_continue_refers_to_survives_the_smallest_window() {
    let mut thread = Thread::new();
    let long = |name: &str| format!("{name} {}", "z".repeat(20_000));
    thread.completed(&long("ORIGINAL"));
    for turn in 0..10 {
        thread.completed(&long(&format!("MIDDLE{turn}")));
    }
    let last = thread.send(&long("LATEST"));
    thread.start(&last);
    for call in 0..30 {
        thread.runs_tool(
            &last,
            &format!("step {call};"),
            &"o".repeat(9000),
            TurnItemStatus::Completed,
        );
    }
    thread.finish(&last, TerminalRunStatus::Interrupted);
    let history = thread.history_within(1);
    for expected in [
        "User: ORIGINAL",
        "User: LATEST",
        "step 29;",
        "step 27;",
        "[This turn was interrupted",
        "entries left out for length]",
    ] {
        assert!(history.contains(expected), "{expected:?} missing");
    }
    assert!(history.len() < 17 * 1024, "{}", history.len());
}

#[test]
fn requests_and_work_share_the_space() {
    let mut thread = Thread::new();
    for turn in 0..20 {
        let run = thread.send(&format!("request {turn} {}", "r".repeat(20_000)));
        thread.start(&run);
        thread.says(&run, &"a".repeat(20_000));
        thread.finish(&run, TerminalRunStatus::Completed);
    }
    let history = thread.history_after();
    assert!(
        history.matches("User: ").count() >= 3,
        "requests crowded out"
    );
    assert!(history.matches("You: ").count() >= 4, "work crowded out");
}

#[test]
fn a_record_that_exactly_fits_is_complete() {
    let history = |window| {
        let mut thread = Thread::new();
        for _ in 0..5 {
            thread.completed(&"q".repeat(3994));
        }
        thread.history_within(window)
    };
    let exact = history(20_000);
    assert!(!exact.contains("left out"), "{exact}");
    assert_eq!(entries_of(&exact).len(), 20_000 + 4 * 2);

    let short = history(19_999);
    let kept: Vec<&str> = entries_of(&short).split("\n\n").collect();
    assert_eq!(kept.len(), 5, "{}", short.len());
    assert_eq!(kept[1], "[1 entries left out for length]");
}

#[test]
fn each_kind_of_entry_has_its_own_cap() {
    let mut thread = Thread::new();
    let run = thread.send(&"1".repeat(50_000));
    thread.start(&run);
    thread.says(&run, &"2".repeat(50_000));
    let done = TurnItemStatus::Completed;
    let plan = "3".repeat(50_000);
    thread.item(&run, TurnItemKind::Plan, done.clone(), None, Some(&plan));
    let title = "4".repeat(50_000);
    thread.item(&run, TurnItemKind::ToolCall, done, Some(&title), None);
    thread.finish(&run, TerminalRunStatus::Completed);
    let history = thread.history_after();
    for (letter, cap) in [('1', 8192), ('2', 6144), ('3', 2048), ('4', 320)] {
        let kept = history
            .split("\n\n")
            .find(|entry| entry.matches(letter).count() > 100)
            .unwrap()
            .matches(letter)
            .count();
        assert!((cap - 20..=cap).contains(&kept), "{letter}: {kept}");
    }
}

#[test]
fn the_latest_interruption_outlives_heavier_later_turns() {
    let mut thread = Thread::new();
    thread.completed("start");
    let cut = thread.send("the cut off request");
    thread.start(&cut);
    thread.finish(&cut, TerminalRunStatus::Interrupted);
    for turn in 0..12 {
        let run = thread.send(&format!("later {turn} {}", "r".repeat(9000)));
        thread.start(&run);
        thread.says(&run, &"a".repeat(9000));
        thread.finish(&run, TerminalRunStatus::Completed);
    }
    let history = thread.history_after();
    assert!(history.contains("[This turn was interrupted"), "{history}");
}
