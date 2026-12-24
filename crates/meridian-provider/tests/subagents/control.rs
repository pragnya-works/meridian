//! Stopping one Codex sub-agent, and writing to it, while the turn goes on.

use super::*;
use meridian_provider::SubAgentMessage;
use std::future::Future;
use tokio::sync::oneshot;

type Delivered = Result<SteerDelivery, ProviderError>;

/// Who a request is about.
pub(super) struct Aim {
    pub(super) provider: Arc<dyn ProviderDriver>,
    pub(super) thread_id: ThreadId,
    pub(super) run_id: RunId,
    /// The launches the turn has shown so far, by title.
    pub(super) launches: HashMap<String, TurnItemId>,
}

impl Aim {
    pub(super) async fn stop(&self, title: &str) -> Delivered {
        self.provider
            .stop_sub_agent(&self.thread_id, &self.run_id, &self.launches[title])
            .await
    }

    pub(super) async fn tell(&self, title: &str, text: &str) -> Delivered {
        let id = TurnItemId::new();
        let message = SubAgentMessage { id: &id, text };
        self.provider
            .message_sub_agent(
                &self.thread_id,
                &self.run_id,
                &self.launches[title],
                message,
            )
            .await
    }
}

/// Plays `script`, runs `act` once the call `cue` shows, and returns what the
/// turn reported and what `act` found.
pub(super) async fn during<T, F>(
    session: &Session,
    script: Value,
    cue: &str,
    act: impl FnOnce(Aim) -> F,
) -> (Report, T)
where
    T: Send + std::fmt::Debug + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let (done, outcome) = oneshot::channel();
    let mut act = Some((act, done));
    let mut launches = HashMap::new();
    let report = session
        .play_with(script, |event, run_id| {
            let ProviderEvent::TurnItemUpdate {
                item_id,
                title: Some(title),
                ..
            } = event
            else {
                return;
            };
            launches.insert(title.clone(), item_id.clone());
            if title == cue
                && let Some((act, done)) = act.take()
            {
                let acting = act(Aim {
                    provider: session.provider.clone(),
                    thread_id: session.thread_id.clone(),
                    run_id: run_id.clone(),
                    launches: launches.clone(),
                });
                tokio::spawn(async move { done.send(acting.await).unwrap() });
            }
        })
        .await;
    (report, outcome.await.expect("the cue never came"))
}

/// What Codex was sent during the turn.
fn heard(report: &Report) -> Vec<Value> {
    serde_json::from_str(report.said()[0]).unwrap()
}

/// Asserts that `heard` tells `to`, or the agent of the conversation, that the
/// user stopped `name`.
fn assert_told_of_stop(heard: &Value, to: Option<&str>, name: &str) {
    match to {
        Some(to) => assert_eq!(heard["steer"], to),
        None => assert!(heard["turn"].as_str().unwrap().starts_with("turn-")),
    }
    let text = heard["text"].as_str().unwrap();
    let start = format!("The user stopped the sub-agent {name} in the app.");
    assert!(text.starts_with(&start), "{text}");
}

fn received() -> Value {
    cx::said("$ROOT", "$TURN", "m", "$RECEIVED")
}

fn finished() -> Value {
    cx::ended("$ROOT", "$TURN", "completed")
}

#[tokio::test]
async fn stopping_one_sub_agent_leaves_the_others_and_the_turn() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "one", "one"),
        cx::started("one", "t1"),
        cx::spawned("$ROOT", "$TURN", "two", "two"),
        cx::started("two", "t2"),
        cx::command("one", "t1", "make", "inProgress"),
        {"await": 2},
        cx::ended("one", "t1", "interrupted"),
        cx::command("two", "t2", "test", "completed"),
        cx::ended("two", "t2", "completed"),
        received(),
        finished(),
    ]);
    let (report, stopped) = during(
        &Session::new(codex()),
        script,
        "run make",
        |aim| async move { aim.stop("Delegate to one").await.unwrap() },
    )
    .await;
    assert_eq!(stopped, SteerDelivery::Accepted);
    // The agent would wait for it in vain, so it is told.
    let heard = heard(&report);
    assert_eq!(heard.len(), 2);
    assert_eq!(heard[0], json!({"interrupt": "one"}));
    assert_told_of_stop(&heard[1], None, "/root/one");
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to one (cancelled)",
            "  tool run make (cancelled)",
            "tool Delegate to two (completed)",
            "  tool run test (completed)",
        ]
    );
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn stopping_a_sub_agent_stops_those_below_it_and_no_other() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "outer", "outer"),
        cx::started("outer", "o"),
        cx::spawned("outer", "o", "inner", "inner"),
        cx::started("inner", "i"),
        cx::spawned("inner", "i", "deep", "deep"),
        cx::started("deep", "d"),
        cx::spawned("$ROOT", "$TURN", "other", "other"),
        cx::started("other", "x"),
        cx::command("deep", "d", "make", "inProgress"),
        {"await": 5},
        received(),
        cx::ended("outer", "o", "interrupted"),
        cx::ended("inner", "i", "interrupted"),
        cx::ended("deep", "d", "interrupted"),
        cx::ended("other", "x", "completed"),
        finished(),
    ]);
    let (report, stopped) = during(
        &Session::new(codex()),
        script,
        "run make",
        |aim| async move {
            let stopped = aim.stop("Delegate to outer").await.unwrap();
            // Any further word of the stop would come ahead of this.
            aim.tell("Delegate to other", "go on").await.unwrap();
            stopped
        },
    )
    .await;
    assert_eq!(stopped, SteerDelivery::Accepted);
    let said = report.said().concat();
    // The one that could launch more goes first.
    assert!(said.starts_with(r#"[{"interrupt":"outer"}"#), "{said}");
    for thread in ["inner", "deep"] {
        assert!(
            said.contains(&format!(r#"{{"interrupt":"{thread}"}}"#)),
            "{said}"
        );
    }
    assert!(!said.contains(r#"{"interrupt":"other"}"#), "{said}");
    // Those below went with it, which nobody needs to be told.
    assert_eq!(said.matches("The user stopped").count(), 1, "{said}");
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to outer (cancelled)",
            "  tool Delegate to inner (cancelled)",
            "    tool Delegate to deep (cancelled)",
            "      tool run make (cancelled)",
            "tool Delegate to other (completed)",
        ]
    );
}

#[tokio::test]
async fn one_launched_below_a_stopped_sub_agent_goes_without_a_word() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "other", "other"),
        cx::started("other", "x"),
        cx::spawned("$ROOT", "$TURN", "outer", "outer"),
        cx::started("outer", "o"),
        cx::command("outer", "o", "make", "inProgress"),
        {"await": 2},
        cx::spawned("outer", "o", "inner", "inner"),
        cx::started("inner", "i"),
        {"await": 5},
        cx::ended("inner", "i", "interrupted"),
        cx::ended("outer", "o", "interrupted"),
        cx::ended("other", "x", "completed"),
        received(),
        finished(),
    ]);
    let session = Session::new(codex());
    let (report, _) = during(&session, script, "run make", |aim| async move {
        aim.stop("Delegate to outer").await.unwrap();
        // Any further word of a stop would come ahead of the last of these.
        for text in ["one", "two"] {
            aim.tell("Delegate to other", text).await.unwrap();
        }
    })
    .await;
    let said = report.said().concat();
    assert!(said.contains(r#"{"interrupt":"inner"}"#), "{said}");
    assert_eq!(said.matches("The user stopped").count(), 1, "{said}");
}

#[tokio::test]
async fn a_sub_agent_stopped_before_it_begins_never_gets_to_work() {
    let calls = [
        // Announced before Codex names the thread the call starts.
        (
            cx::collab(false, "s1", "spawnAgent", &[]),
            Some(cx::collab(true, "s1", "spawnAgent", &["late"])),
        ),
        // Named at once, a moment before the thread begins.
        (cx::spawned("$ROOT", "$TURN", "late", "late"), None),
    ];
    for (call, named) in calls {
        let mut script = vec![
            call,
            cx::command("$ROOT", "$TURN", "wait", "inProgress"),
            json!({"await": 1}),
        ];
        script.extend(named);
        script.extend([
            cx::started("late", "l1"),
            json!({"await": 3}),
            cx::ended("late", "l1", "interrupted"),
            received(),
            finished(),
        ]);
        let session = Session::new(codex());
        let (report, stopped) = during(&session, script.into(), "run wait", |aim| async move {
            let launch = aim.launches.keys().find(|title| *title != "run wait");
            let launch = launch.unwrap().clone();
            let stopped = aim.stop(&launch).await.unwrap();
            // Lets the script go on now that the stop is known.
            aim.provider
                .steer_turn(&aim.thread_id, &aim.run_id, &session_note(), &[])
                .await
                .unwrap();
            stopped
        })
        .await;
        assert_eq!(stopped, SteerDelivery::Accepted);
        let said = report.said().concat();
        assert!(said.contains(r#"{"interrupt":"late"}"#), "{said}");
        assert!(
            said.contains("stopped the sub-agent /root/late in"),
            "{said}"
        );
        assert!(report.outline()[0].ends_with("(cancelled)"));
        assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    }
}

/// A message to the agent of the conversation itself.
fn session_note() -> Message {
    Session::new(codex()).request("go on".into()).prompt
}

#[tokio::test]
async fn a_stopped_sub_agent_can_be_put_to_work_again() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "child", "helper"),
        cx::started("child", "c1"),
        cx::command("child", "c1", "make", "inProgress"),
        {"await": 2},
        cx::ended("child", "c1", "interrupted"),
        cx::activity("$ROOT", "$TURN", "again", "interacted", "child"),
        cx::started("child", "c2"),
        cx::command("child", "c2", "test", "completed"),
        cx::ended("child", "c2", "completed"),
        received(),
        finished(),
    ]);
    let (report, _) = during(
        &Session::new(codex()),
        script,
        "run make",
        |aim| async move { aim.stop("Delegate to helper").await.unwrap() },
    )
    .await;
    // The agent asked for more of it, which the earlier stop does not cover.
    let interrupts = report.said().concat().matches("interrupt\"").count();
    assert_eq!(interrupts, 1);
    assert_eq!(report.outline()[0], "tool Delegate to helper (completed)");
}

#[tokio::test]
async fn only_a_working_sub_agent_can_be_stopped_or_told_anything() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "child", "helper"),
        cx::started("child", "c1"),
        cx::ended("child", "c1", "completed"),
        cx::collab(false, "s1", "spawnAgent", &[]),
        cx::collab(true, "s1", "spawnAgent", &["older"]),
        cx::started("older", "o1"),
        cx::ended("older", "o1", "completed"),
        cx::collab(false, "w1", "wait", &["older"]),
        cx::command("$ROOT", "$TURN", "own", "inProgress"),
        {"await": 1},
        received(),
        finished(),
    ]);
    let session = Session::new(codex());
    let (report, outcomes) = during(&session, script, "run own", |mut aim| async move {
        let mut outcomes = vec![];
        // Those that are done, and calls that started none.
        assert_eq!(aim.launches.len(), 4);
        for title in aim.launches.keys() {
            outcomes.push(aim.stop(title).await.unwrap());
            outcomes.push(aim.tell(title, "hello").await.unwrap());
        }
        let run_id = std::mem::replace(&mut aim.run_id, RunId::new());
        outcomes.push(aim.stop("Delegate to helper").await.unwrap());
        aim.run_id = run_id;
        let own = std::mem::replace(&mut aim.thread_id, ThreadId::new());
        outcomes.push(aim.tell("Delegate to helper", "hello").await.unwrap());
        aim.thread_id = own;
        let note = session_note();
        let sent = aim
            .provider
            .steer_turn(&aim.thread_id, &aim.run_id, &note, &[]);
        sent.await.unwrap();
        outcomes
    })
    .await;
    assert_eq!(outcomes, [SteerDelivery::Unavailable; 10]);
    let said = report.said().concat();
    assert!(
        !said.contains("child") && !said.contains("interrupt"),
        "{said}"
    );
}

#[tokio::test]
async fn a_stop_that_meets_the_end_of_the_sub_agent_is_no_failure() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "gone", "gone"),
        cx::started("gone", "g1"),
        cx::command("gone", "g1", "make", "inProgress"),
        {"await": 1},
        cx::ended("gone", "g1", "completed"),
        finished(),
    ]);
    let (report, stopped) = during(
        &Session::new(codex()),
        script,
        "run make",
        |aim| async move { aim.stop("Delegate to gone").await.unwrap() },
    )
    .await;
    assert_eq!(stopped, SteerDelivery::Accepted);
    assert_eq!(report.outline()[0], "tool Delegate to gone (completed)");
}

#[tokio::test]
async fn a_stop_codex_refuses_is_reported_and_forgotten() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "stuck", "stuck"),
        cx::started("stuck", "s1"),
        cx::command("stuck", "s1", "make", "inProgress"),
        {"await": 1},
        cx::spawned("stuck", "s1", "below", "below"),
        cx::started("below", "b1"),
        cx::ended("below", "b1", "completed"),
        cx::ended("stuck", "s1", "completed"),
        received(),
        finished(),
    ]);
    let (report, stopped) = during(
        &Session::new(codex()),
        script,
        "run make",
        |aim| async move {
            let error = aim.stop("Delegate to stuck").await.unwrap_err();
            error.to_string()
        },
    )
    .await;
    assert!(stopped.contains("internal error"), "{stopped}");
    // One launched after that is not stopped on account of it.
    assert_eq!(report.said(), [r#"[{"interrupt":"stuck"}]"#]);
    assert_eq!(report.outline()[0], "tool Delegate to stuck (completed)");
}

#[tokio::test]
async fn a_message_reaches_the_one_sub_agent_it_is_for() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "one", "one"),
        cx::started("one", "t1"),
        cx::spawned("$ROOT", "$TURN", "two", "two"),
        cx::started("two", "t2"),
        cx::command("two", "t2", "make", "inProgress"),
        {"await": 1},
        cx::ended("one", "t1", "completed"),
        cx::ended("two", "t2", "completed"),
        received(),
        finished(),
    ]);
    let (report, sent) = during(
        &Session::new(codex()),
        script,
        "run make",
        |aim| async move {
            aim.tell("Delegate to two", "script: \"quotes\"\nand lines")
                .await
                .unwrap()
        },
    )
    .await;
    assert_eq!(sent, SteerDelivery::Accepted);
    let said: Value = serde_json::from_str(report.said()[0]).unwrap();
    assert_eq!(
        said,
        json!([{"steer": "two", "turn": "t2", "text": "script: \"quotes\"\nand lines"}])
    );
    // It is not the agent's to answer and shows in no reply of its own.
    assert_eq!(report.replies.len(), 1);
}

#[tokio::test]
async fn the_agent_passes_on_what_codex_takes_from_nobody_else() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "kept-one", "one"),
        cx::started("kept-one", "t1"),
        cx::spawned("$ROOT", "$TURN", "kept-two", "two"),
        cx::started("kept-two", "t2"),
        cx::command("kept-two", "t2", "make", "inProgress"),
        {"await": 1},
        // A word to another sub-agent is not the message.
        cx::activity("$ROOT", "$TURN", "a1", "interacted", "kept-one"),
        cx::ended("kept-one", "t1", "completed"),
        cx::activity("$ROOT", "$TURN", "a2", "interacted", "kept-two"),
        cx::ended("kept-two", "t2", "completed"),
        received(),
        finished(),
    ]);
    let session = Session::new(codex());
    let (report, sent) = during(&session, script, "run make", |aim| async move {
        aim.tell("Delegate to two", "\"quotes\"\nand lines").await
    })
    .await;
    assert_eq!(sent.unwrap(), SteerDelivery::Accepted);
    let heard = heard(&report);
    assert_eq!(heard.len(), 1);
    assert!(heard[0]["turn"].as_str().unwrap().starts_with("turn-"));
    let text = heard[0]["text"].as_str().unwrap();
    assert!(text.contains("the sub-agent /root/kept-two in"), "{text}");
    assert!(text.ends_with("\n\n\"quotes\"\nand lines"), "{text}");
}

#[tokio::test]
async fn a_message_counts_as_passed_on_only_if_it_was() {
    let passing = cx::activity("$ROOT", "$TURN", "a", "interacted", "kept-child");
    let ending = cx::ended("kept-child", "c1", "completed");
    // Codex tells the agent of the end by itself.
    let told = cx::activity("$ROOT", "$TURN", "end", "completed", "kept-child");
    let cases = [
        // Codex keeps it for a sub-agent that is done, which may yet read it.
        (vec![ending.clone(), passing], true),
        (vec![ending, told], false),
    ];
    for (events, passed_on) in cases {
        let mut script = vec![
            cx::spawned("$ROOT", "$TURN", "kept-child", "helper"),
            cx::started("kept-child", "c1"),
            cx::command("kept-child", "c1", "make", "inProgress"),
            json!({"await": 1}),
        ];
        script.extend(events);
        script.push(finished());
        let session = Session::new(codex());
        let (report, sent) = during(&session, script.into(), "run make", |aim| async move {
            aim.tell("Delegate to helper", "hello").await
        })
        .await;
        match sent.unwrap_err() {
            ProviderError::Unconfirmed(reason) => {
                assert!(passed_on);
                assert!(reason.contains("was done"), "{reason}");
            }
            ProviderError::Runtime(reason) => {
                assert!(!passed_on);
                assert_eq!(reason, "The agent did not pass this message on.");
            }
            error => panic!("{error}"),
        }
        assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    }
}

#[tokio::test]
async fn what_the_agent_wrote_before_it_read_the_message_is_not_the_message() {
    for passed_on in [true, false] {
        let mut script = vec![
            cx::spawned("$ROOT", "$TURN", "kept-slow", "helper"),
            cx::started("kept-slow", "c1"),
            cx::command("kept-slow", "c1", "make", "inProgress"),
            json!({"await": 1}),
            // It was already writing this when the user's message came in.
            cx::activity("$ROOT", "$TURN", "own", "interacted", "kept-slow"),
            json!({"await": 2}),
        ];
        if passed_on {
            let pass = cx::activity("$ROOT", "$TURN", "pass", "interacted", "kept-slow");
            script.push(pass);
        }
        script.push(cx::ended("kept-slow", "c1", "completed"));
        script.push(finished());
        let session = Session::new(codex());
        let (_, sent) = during(&session, script.into(), "run make", |aim| async move {
            aim.tell("Delegate to helper", "hello").await
        })
        .await;
        match sent {
            Ok(delivery) => {
                assert!(passed_on, "it took the agent's own message for the user's");
                assert_eq!(delivery, SteerDelivery::Accepted);
            }
            Err(error) => {
                assert!(!passed_on, "{error}");
                assert!(error.to_string().contains("did not pass"), "{error}");
            }
        }
    }
}

#[tokio::test]
async fn an_agent_that_is_done_still_passes_messages_on() {
    for (child, delivery) in [
        ("kept-child", SteerDelivery::Accepted),
        ("kept-refused", SteerDelivery::Unavailable),
    ] {
        let script = json!([
            cx::spawned("$ROOT", "$TURN", child, "helper"),
            cx::started(child, "c1"),
            cx::said("$ROOT", "$TURN", "m", "done"),
            finished(),
            cx::command(child, "c1", "make", "inProgress"),
            {"await": 1},
            cx::ended(child, "c1", "completed"),
        ]);
        let session = Session::new(codex());
        let (report, sent) = during(&session, script, "run make", |aim| async move {
            aim.tell("Delegate to helper", "hello").await
        })
        .await;
        assert_eq!(sent.unwrap(), delivery);
        assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    }
}

#[tokio::test]
async fn whoever_launched_a_stopped_sub_agent_is_told() {
    for (outer, direct) in [("outer", true), ("kept-outer", false)] {
        let script = json!([
            cx::spawned("$ROOT", "$TURN", outer, "outer"),
            cx::started(outer, "o"),
            cx::spawned(outer, "o", "inner", "inner"),
            cx::started("inner", "i"),
            cx::command("inner", "i", "make", "inProgress"),
            {"await": 2},
            cx::ended("inner", "i", "interrupted"),
            cx::ended(outer, "o", "completed"),
            received(),
            finished(),
        ]);
        let session = Session::new(codex());
        let (report, stopped) = during(&session, script, "run make", |aim| async move {
            aim.stop("Delegate to inner").await
        })
        .await;
        assert_eq!(stopped.unwrap(), SteerDelivery::Accepted);
        let heard = heard(&report);
        assert_eq!(heard[0], json!({"interrupt": "inner"}));
        assert_told_of_stop(&heard[1], direct.then_some(outer), "/root/inner");
        let asked = heard[1]["text"].as_str().unwrap();
        assert_eq!(asked.contains("/root/kept-outer launched it"), !direct);
    }
}

#[tokio::test]
async fn an_agent_that_is_done_is_not_woken_over_a_stop() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "child", "helper"),
        cx::started("child", "c1"),
        cx::said("$ROOT", "$TURN", "m", "done"),
        finished(),
        cx::command("child", "c1", "make", "inProgress"),
        {"await": 2},
        cx::said("child", "c1", "heard", "$RECEIVED"),
        cx::ended("child", "c1", "interrupted"),
    ]);
    let session = Session::new(codex());
    let (report, _) = during(&session, script, "run make", |aim| async move {
        aim.stop("Delegate to helper").await.unwrap();
        // It would come after word of the stop.
        aim.tell("Delegate to helper", "last").await.unwrap()
    })
    .await;
    assert_eq!(report.said(), ["done"]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    let outline = report.outline().concat();
    assert!(outline.contains("last"), "{outline}");
    assert!(!outline.contains("The user stopped"), "{outline}");
}

#[tokio::test]
async fn a_codex_that_cannot_describe_its_sub_agents_is_written_to_directly() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "old", "helper"),
        cx::started("old", "c1"),
        cx::command("old", "c1", "make", "inProgress"),
        {"await": 1},
        cx::ended("old", "c1", "completed"),
        received(),
        finished(),
    ]);
    let session = Session::new(codex());
    let (report, sent) = during(&session, script, "run make", |aim| async move {
        aim.tell("Delegate to helper", "hello").await
    })
    .await;
    assert_eq!(sent.unwrap(), SteerDelivery::Accepted);
    let expected = json!({"steer": "old", "turn": "c1", "text": "hello"});
    assert_eq!(heard(&report), [expected]);
}

#[tokio::test]
async fn a_message_that_does_not_arrive_says_why() {
    #[derive(Debug, PartialEq)]
    enum Fate {
        NotWorking,
        Refused,
        Unconfirmed,
    }
    for (text, expected) in [
        ("too late", Fate::NotWorking),
        ("next turn", Fate::NotWorking),
        ("review", Fate::NotWorking),
        ("too long", Fate::Refused),
        // It may have arrived for all anyone knows.
        ("refused", Fate::Unconfirmed),
        ("another turn", Fate::Unconfirmed),
    ] {
        let script = json!([
            cx::spawned("$ROOT", "$TURN", "child", "helper"),
            cx::started("child", "c1"),
            cx::command("child", "c1", "make", "inProgress"),
            {"await": 1},
            cx::ended("child", "c1", "completed"),
            finished(),
        ]);
        let session = Session::new(codex());
        let (report, sent) = during(&session, script, "run make", |aim| async move {
            aim.tell("Delegate to helper", text).await
        })
        .await;
        let fate = match sent {
            Ok(SteerDelivery::Unavailable) => Fate::NotWorking,
            Err(ProviderError::Runtime(reason)) => {
                assert_eq!(reason, "Codex refused the message: input is too long");
                Fate::Refused
            }
            Err(ProviderError::Unconfirmed(_)) => Fate::Unconfirmed,
            sent => panic!("{text}: {sent:?}"),
        };
        assert_eq!(fate, expected, "{text}");
        assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    }
}

#[tokio::test]
async fn a_turn_being_stopped_takes_no_more_requests() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "child", "helper"),
        cx::started("child", "c1"),
        cx::command("child", "c1", "make", "inProgress"),
        {"await": 2},
        cx::ended("child", "c1", "interrupted"),
        cx::ended("$ROOT", "$TURN", "interrupted"),
    ]);
    let (report, outcomes) = during(
        &Session::new(codex()),
        script,
        "run make",
        |aim| async move {
            let (thread_id, run_id) = (aim.thread_id.clone(), aim.run_id.clone());
            aim.provider
                .interrupt_turn(thread_id, run_id)
                .await
                .unwrap();
            let title = "Delegate to helper";
            [
                aim.stop(title).await.unwrap(),
                aim.tell(title, "hi").await.unwrap(),
            ]
        },
    )
    .await;
    assert_eq!(outcomes, [SteerDelivery::Unavailable; 2]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Interrupted));
}

#[tokio::test]
async fn an_agent_that_cannot_do_it_says_so_up_front() {
    // An ACP agent decides for each sub-agent, not for all of them.
    let can = claude().descriptor().capabilities;
    assert!(!can.stop_sub_agents && !can.message_sub_agents);
    let can = codex().descriptor().capabilities;
    assert!(can.stop_sub_agents && can.message_sub_agents);
    let aim = Aim {
        provider: claude(),
        thread_id: ThreadId::new(),
        run_id: RunId::new(),
        launches: HashMap::from([("x".to_owned(), TurnItemId::new())]),
    };
    assert_eq!(aim.stop("x").await.unwrap(), SteerDelivery::Unavailable);
    assert_eq!(
        aim.tell("x", "hi").await.unwrap(),
        SteerDelivery::Unavailable
    );
}
