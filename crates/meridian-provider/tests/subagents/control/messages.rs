use super::super::*;
use super::{during, finished, heard, received};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::SteerDelivery;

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
    let told = cx::activity("$ROOT", "$TURN", "end", "completed", "kept-child");
    let cases = [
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
