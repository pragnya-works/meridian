use super::super::control::during;
use super::super::*;
use super::{
    ROOT, announced, answered, command, heard, idle, launched, received, says, script, state,
};
use crate::children::update;
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::SteerDelivery;

#[tokio::test]
async fn how_a_sub_agent_ended_shows_on_its_launch() {
    for (reason, ended) in [
        ("cancelled", "cancelled"),
        ("error", "failed"),
        ("refusal", "failed"),
        ("max_tokens", "completed"),
    ] {
        let script = script([
            launched(ROOT, "one").into(),
            vec![idle(ROOT, "one", reason), answered()],
        ]);
        let report = Session::new(claude()).play(script).await;
        assert_eq!(
            report.outline(),
            [format!("tool launch one ({ended})")],
            "{reason}"
        );
    }
}

#[tokio::test]
async fn stopping_a_sub_agent_cancels_its_session_and_those_below_it() {
    let script = script([
        vec![state("running")],
        launched(ROOT, "outer").into(),
        launched("outer", "inner").into(),
        launched(ROOT, "other").into(),
        vec![command("inner", "make", "pending"), answered()],
        vec![json!({"await": 2}), received()],
        vec![
            idle("outer", "inner", "cancelled"),
            idle(ROOT, "outer", "cancelled"),
            idle(ROOT, "other", "end_turn"),
            state("idle"),
        ],
    ]);
    let (report, stopped) = during(
        &Session::new(claude()),
        script,
        "run make",
        |aim| async move { aim.stop("launch outer").await.unwrap() },
    )
    .await;
    assert_eq!(stopped, SteerDelivery::Accepted);
    let heard = heard(&report);
    for session in ["outer", "inner"] {
        assert!(
            heard.contains(&format!(r#"{{"cancel":"{session}"}}"#)),
            "{heard}"
        );
    }
    assert!(!heard.contains("other"), "{heard}");
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    assert_eq!(
        report.outline(),
        [
            "tool launch outer (cancelled)",
            "  tool launch inner (cancelled)",
            "    tool run make (cancelled)",
            "tool launch other (completed)",
        ]
    );
}

#[tokio::test]
async fn only_a_working_sub_agent_that_says_so_can_be_stopped() {
    let script = script([
        launched(ROOT, "done").into(),
        vec![idle(ROOT, "done", "end_turn")],
        vec![announced(ROOT, "kept", json!({}))],
        vec![command("kept", "keeps", "pending")],
        vec![command(ROOT, "own", "pending"), json!({"await": 1})],
        vec![received(), idle(ROOT, "kept", "end_turn"), answered()],
    ]);
    let session = Session::new(claude());
    let (report, outcomes) = during(&session, script, "run own", |mut aim| async move {
        let mut outcomes = vec![];
        for title in ["launch done", "kept", "run own"] {
            outcomes.push(aim.stop(title).await.unwrap());
        }
        let run_id = std::mem::replace(&mut aim.run_id, RunId::new());
        outcomes.push(aim.stop("launch done").await.unwrap());
        aim.run_id = run_id;
        aim.provider
            .steer_turn(&aim.thread_id, &aim.run_id, &note(), &[])
            .await
            .unwrap();
        outcomes
    })
    .await;
    assert_eq!(outcomes, [SteerDelivery::Unavailable; 4]);
    assert!(
        !heard(&report).contains(r#"{"cancel":"kept"}"#),
        "{}",
        heard(&report)
    );
}

pub(crate) fn note() -> Message {
    Session::new(claude()).request("go on".into()).prompt
}

#[tokio::test]
async fn stopping_the_turn_stops_the_sub_agents_that_outlasted_the_prompt() {
    let script = script([
        launched(ROOT, "one").into(),
        vec![answered(), command("one", "make", "pending")],
        vec![json!({"await": 2})],
    ]);
    let report = Session::new(claude())
        .stop(
            script,
            |event| matches!(event, ProviderEvent::TurnItemUpdate { title, .. } if title.as_deref() == Some("run make")),
        )
        .await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Interrupted));
}

#[tokio::test]
async fn a_stop_for_another_turn_touches_nothing() {
    let script = script([
        launched(ROOT, "one").into(),
        vec![command("one", "make", "pending"), json!({"await": 1})],
        vec![received(), idle(ROOT, "one", "end_turn"), answered()],
    ]);
    let session = Session::new(claude());
    let (report, stopped) = during(&session, script, "run make", |mut aim| async move {
        let run_id = std::mem::replace(&mut aim.run_id, RunId::new());
        let stopped = aim.stop("launch one").await.unwrap();
        aim.run_id = run_id;
        aim.provider
            .steer_turn(&aim.thread_id, &aim.run_id, &note(), &[])
            .await
            .unwrap();
        stopped
    })
    .await;
    assert_eq!(stopped, SteerDelivery::Unavailable);
    assert!(
        !heard(&report).contains("cancel\":\"one"),
        "{}",
        heard(&report)
    );
}

#[tokio::test]
async fn stopping_one_sub_agent_leaves_the_others_and_their_calls_alone() {
    let script = script([
        launched(ROOT, "one").into(),
        launched(ROOT, "two").into(),
        vec![command("two", "test", "pending")],
        vec![command("one", "make", "pending"), json!({"await": 1})],
        vec![received(), idle(ROOT, "one", "cancelled")],
        vec![idle(ROOT, "two", "end_turn"), answered()],
    ]);
    let session = Session::new(claude());
    let (report, stopped) = during(&session, script, "run make", |aim| async move {
        aim.stop("launch one").await.unwrap()
    })
    .await;
    assert_eq!(stopped, SteerDelivery::Accepted);
    assert!(
        !heard(&report).contains("cancel\":\"two"),
        "{}",
        heard(&report)
    );
    assert_eq!(
        report.outline()[..4],
        [
            "tool launch one (cancelled)",
            "  tool run make (cancelled)",
            "tool launch two (completed)",
            "  tool run test (completed)",
        ]
    );
}

#[tokio::test]
async fn stopping_the_turn_cancels_every_sub_agent() {
    let script = script([
        launched(ROOT, "one").into(),
        launched(ROOT, "two").into(),
        vec![command("one", "make", "pending"), json!({"await": 3})],
        vec![
            received(),
            idle(ROOT, "one", "cancelled"),
            idle(ROOT, "two", "cancelled"),
            json!({"jsonrpc": "2.0", "id": "$PROMPT", "result": {"stopReason": "cancelled"}}),
        ],
    ]);
    let session = Session::new(claude());
    let report = session
        .stop(script, |event| {
            matches!(event, ProviderEvent::TurnItemUpdate { title: Some(title), .. } if title == "run make")
        })
        .await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Interrupted));
    let heard = heard(&report);
    for child in ["one", "two"] {
        assert!(heard.contains(&format!("cancel\":\"{child}")), "{heard}");
    }
}

#[tokio::test]
async fn a_prompt_the_agent_gives_up_on_by_itself_is_not_completed() {
    let gave_up = json!({"jsonrpc": "2.0", "id": "$PROMPT", "result": {"stopReason": "cancelled"}});
    let report = Session::new(claude()).play(script([vec![gave_up]])).await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Cancelled));
}

#[tokio::test]
async fn a_stop_that_meets_a_finished_reply_leaves_the_turn_completed() {
    let script = script([vec![says(ROOT, "done"), json!({"await": 1}), answered()]]);
    let report = Session::new(claude())
        .stop(script, |event| {
            matches!(event, ProviderEvent::AssistantDelta { .. })
        })
        .await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn a_stopped_sub_agent_that_starts_over_is_stopped_again() {
    let again = update(
        ROOT,
        json!({"sessionUpdate": "subagent_update", "sessionId": "one",
               "state": {"state": "running"}}),
    );
    let script = script([
        launched(ROOT, "one").into(),
        vec![
            command("one", "make", "pending"),
            json!({"await": 1}),
            idle(ROOT, "one", "cancelled"),
            again,
            json!({"await": 2}),
            received(),
            idle(ROOT, "one", "cancelled"),
            answered(),
        ],
    ]);
    let (report, stopped) = during(
        &Session::new(claude()),
        script,
        "run make",
        |aim| async move { aim.stop("launch one").await.unwrap() },
    )
    .await;
    assert_eq!(stopped, SteerDelivery::Accepted);
    let heard = heard(&report);
    assert_eq!(heard.matches(r#"{"cancel":"one"}"#).count(), 2, "{heard}");
    assert_eq!(report.outline()[0], "tool launch one (cancelled)");
}
