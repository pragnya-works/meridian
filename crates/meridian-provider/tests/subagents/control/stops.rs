use super::super::*;
use super::{assert_told_of_stop, during, finished, heard, received};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::SteerDelivery;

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
            aim.tell("Delegate to other", "go on").await.unwrap();
            stopped
        },
    )
    .await;
    assert_eq!(stopped, SteerDelivery::Accepted);
    let said = report.said().concat();
    assert!(said.starts_with(r#"[{"interrupt":"outer"}"#), "{said}");
    for thread in ["inner", "deep"] {
        assert!(
            said.contains(&format!(r#"{{"interrupt":"{thread}"}}"#)),
            "{said}"
        );
    }
    assert!(!said.contains(r#"{"interrupt":"other"}"#), "{said}");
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
        (
            cx::collab(false, "s1", "spawnAgent", &[]),
            Some(cx::collab(true, "s1", "spawnAgent", &["late"])),
        ),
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
    assert_eq!(report.said(), [r#"[{"interrupt":"stuck"}]"#]);
    assert_eq!(report.outline()[0], "tool Delegate to stuck (completed)");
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
        aim.tell("Delegate to helper", "last").await.unwrap()
    })
    .await;
    assert_eq!(report.said(), ["done"]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    let outline = report.outline().concat();
    assert!(outline.contains("last"), "{outline}");
    assert!(!outline.contains("The user stopped"), "{outline}");
}
