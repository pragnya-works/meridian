use super::super::*;
use super::{after, answered, command, says, script, started, status, steering};
use meridian_core::domain::TurnItemStatus;
use meridian_core::orchestration::TerminalRunStatus;

const BEFORE_GIVING_UP: Duration = Duration::from_secs(8);

#[tokio::test]
async fn a_stopped_turn_interrupts_the_parent_that_reads_a_report() {
    let session = steering(&[("MOCK_OPENCODE_BUSY", "20")]);
    let play = script([
        started("alpha").into(),
        started("beta").into(),
        vec![
            status("alpha", "completed"),
            answered(),
            command("beta", "in_progress"),
            after(1),
            status("beta", "interrupted"),
        ],
    ]);
    let report = session
        .stop(play, |event| {
            matches!(event, ProviderEvent::TurnItemUpdate { title: Some(title), .. }
                     if title == "shell")
        })
        .await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Interrupted));
    assert!(
        report
            .items
            .iter()
            .all(|item| item.status != TurnItemStatus::Streaming)
    );
}

#[tokio::test]
async fn a_stop_that_no_sub_agent_answers_still_ends_the_turn() {
    let play = script([
        started("alpha").into(),
        vec![command("alpha", "in_progress"), answered()],
    ]);
    let report = steering(&[])
        .stop(play, |event| {
            matches!(event, ProviderEvent::TurnItemUpdate { title: Some(title), .. }
                     if title == "shell")
        })
        .await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Interrupted));
}

#[tokio::test]
async fn a_prompt_the_agent_refuses_leaves_no_sub_agent_running() {
    let session = steering(&[]);
    let play = script([
        started("alpha").into(),
        vec![
            json!({"jsonrpc": "2.0", "id": "$PROMPT",
                   "error": {"code": -32000, "message": "model unavailable"}}),
            after(1),
            status("alpha", "interrupted"),
            says("m1", "$RECEIVED"),
        ],
    ]);
    let report = timeout(BEFORE_GIVING_UP, session.play(play))
        .await
        .expect("the turn waited for a sub-agent that had ended");
    assert_eq!(report.outcome, Some(TerminalRunStatus::Failed));
    let heard: Vec<Value> = serde_json::from_str(report.said()[0]).unwrap();
    assert_eq!(heard, [json!({"close": "alpha"})]);
    assert!(
        report.outline()[0].ends_with("(cancelled)"),
        "{:#?}",
        report.outline()
    );
}

#[tokio::test]
async fn another_session_s_sub_agents_are_not_this_turn_s() {
    let mut stray = status("stray", "running");
    stray["params"]["rootSessionId"] = json!("someone-else");
    let report = steering(&[])
        .play(json!([stray, says("m1", "Hello."), answered()]))
        .await;
    assert!(report.outline().is_empty(), "{:#?}", report.outline());
}

#[tokio::test]
async fn an_agent_that_dies_while_its_sub_agent_works_fails_the_turn() {
    let session = steering(&[]);
    let play = script([
        started("alpha").into(),
        vec![command("alpha", "in_progress"), json!({"exit": 3})],
    ]);
    let (events, mut received) = mpsc::channel(512);
    let request = session.request(format!("script:{play}"));
    let turn = session.provider.start_turn(request, events);
    let drained = async { while received.recv().await.is_some() {} };
    let (ended, ()) = timeout(DEADLINE, async { tokio::join!(turn, drained) })
        .await
        .expect("the turn outlived its agent");
    let error = ended.unwrap_err().to_string();
    assert!(error.contains("agent transport closed"), "{error}");
}

#[tokio::test]
async fn a_stopped_parent_is_ready_for_the_next_turn() {
    let session = steering(&[("MOCK_OPENCODE_BUSY", "2")]);
    let play = script([
        started("alpha").into(),
        vec![
            status("alpha", "completed"),
            answered(),
            after(1),
            says("m1", "reading"),
            after(5),
            says("m2", "$RECEIVED"),
        ],
    ]);
    let report = session
        .stop(play, |event| {
            matches!(event, ProviderEvent::AssistantDelta { text, .. } if text == "reading")
        })
        .await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Interrupted));
    let heard: Vec<Value> = serde_json::from_str(report.said().last().unwrap()).unwrap();
    let root = json!("mock-session");
    assert_eq!(
        heard[heard.len() - 2..],
        [json!({"close": root}), json!({"resume": root})]
    );
}
