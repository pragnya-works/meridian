//! Sub-agents in sessions of their own, as Claude Code runs them for a client
//! that follows them. The messages are those of claude-agent-acp 0.119.2.

use super::control::during;
use super::*;

/// The turn's own session, which the mock fills in.
const ROOT: &str = "$SESSION";

fn update(session: &str, update: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": "session/update",
           "params": {"sessionId": session, "update": update}})
}

/// What a session says of the agent's own state.
fn state(state: &str) -> Value {
    state_of(ROOT, state)
}

fn state_of(session: &str, state: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "_claude/sdkMessage", "params": {
        "sessionId": session,
        "message": {"type": "system", "subtype": "session_state_changed", "state": state},
    }})
}

/// The prompt returns.
fn answered() -> Value {
    json!({"jsonrpc": "2.0", "id": "$PROMPT", "result": {"stopReason": "end_turn"}})
}

fn says(session: &str, text: &str) -> Value {
    let content = json!({"type": "text", "text": text});
    update(
        session,
        json!({"sessionUpdate": "agent_message_chunk", "content": content}),
    )
}

fn command(session: &str, call: &str, status: &str) -> Value {
    update(
        session,
        json!({"sessionUpdate": "tool_call", "toolCallId": call,
               "title": format!("run {call}"), "status": status}),
    )
}

fn announced(parent: &str, child: &str, capabilities: Value) -> Value {
    update(
        parent,
        json!({"sessionUpdate": "subagent_update", "sessionId": child, "title": child,
               "capabilities": capabilities, "state": {"state": "running"}}),
    )
}

/// A sub-agent launched by the call `launch {child}` of `parent`: the call,
/// the new session, the message that ties the two, and the call's return,
/// which does not wait for the sub-agent.
fn launched(parent: &str, child: &str) -> [Value; 4] {
    let call = format!("call-{child}");
    [
        update(
            parent,
            json!({"sessionUpdate": "tool_call", "toolCallId": call,
                   "title": format!("launch {child}"), "status": "pending",
                   "rawInput": {"prompt": "look around"}}),
        ),
        announced(parent, child, json!({"cancel": {}})),
        update(
            parent,
            json!({"sessionUpdate": "session_message", "messageId": call,
                   "senderSessionId": parent, "recipientSessionId": child}),
        ),
        update(
            parent,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": call,
                   "status": "completed"}),
        ),
    ]
}

fn idle(parent: &str, child: &str, reason: &str) -> Value {
    update(
        parent,
        json!({"sessionUpdate": "subagent_update", "sessionId": child,
               "state": {"state": "idle", "stopReason": reason}}),
    )
}

fn script<const N: usize>(parts: [Vec<Value>; N]) -> Value {
    parts.into_iter().flatten().collect()
}

/// What the agent was sent during the turn.
fn heard(report: &Report) -> String {
    report.said().concat()
}

/// Says what the client sent so far.
fn received() -> Value {
    says(ROOT, "$RECEIVED")
}

#[tokio::test]
async fn the_turn_lasts_until_the_sub_agents_are_done_and_the_agent_is_idle() {
    let script = script([
        vec![state("running")],
        launched(ROOT, "one").into(),
        vec![says(ROOT, "started"), answered()],
        vec![
            command("one", "make", "completed"),
            says("one", "made it"),
            idle(ROOT, "one", "end_turn"),
        ],
        // The agent goes on once it hears that its sub-agent is done.
        vec![says(ROOT, "all done"), state("idle")],
    ]);
    let mut launch = vec![];
    let report = Session::new(claude())
        .play_with(script, |event, _| {
            if let ProviderEvent::TurnItemUpdate {
                status,
                payload: Some(payload),
                ..
            } = event
                && payload["toolCallId"] == "call-one"
            {
                launch.push((status.clone(), payload["stoppable"] == true));
            }
        })
        .await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    assert_eq!(report.said(), ["started", "all done"]);
    assert_eq!(
        report.outline(),
        [
            "tool launch one (completed)",
            "  tool run make (completed)",
            "  said made it (completed)",
        ]
    );
    // It can be stopped while it works, and works on after its call returned.
    let working = (TurnItemStatus::Streaming, true);
    assert_eq!(
        launch.iter().filter(|seen| **seen == working).count(),
        2,
        "{launch:?}"
    );
    assert_eq!(launch.last(), Some(&(TurnItemStatus::Completed, false)));
}

#[tokio::test]
async fn an_agent_that_says_nothing_of_its_state_is_done_with_its_sub_agents() {
    let script = script([
        launched(ROOT, "one").into(),
        vec![answered(), says("one", "made it")],
        vec![idle(ROOT, "one", "end_turn")],
    ]);
    let report = Session::new(claude()).play(script).await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    assert_eq!(report.outline().len(), 2);
}

#[tokio::test]
async fn an_agent_without_sub_agents_is_done_when_its_prompt_returns() {
    // Claude says it is idle only after it answered.
    let script = script([vec![state("running"), says(ROOT, "hi"), answered()]]);
    let report = Session::new(claude()).play(script).await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    assert_eq!(report.said(), ["hi"]);
}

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

/// A message to the agent itself.
fn note() -> Message {
    Session::new(claude()).request("go on".into()).prompt
}

#[tokio::test]
async fn stopping_the_turn_stops_the_sub_agents_that_outlasted_the_prompt() {
    let script = script([
        launched(ROOT, "one").into(),
        vec![answered(), command("one", "make", "pending")],
        // The cancel of the turn's session and that of the sub-agent's.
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
async fn a_message_while_only_sub_agents_work_is_the_next_prompt() {
    let script = script([
        launched(ROOT, "one").into(),
        vec![says(ROOT, "started"), answered()],
        vec![command("one", "make", "pending")],
    ]);
    let next = script_of(&[
        says(ROOT, "heard"),
        idle(ROOT, "one", "end_turn"),
        json!({"jsonrpc": "2.0", "id": "$PROMPT", "result": {"stopReason": "end_turn"}}),
    ]);
    let session = Session::new(claude());
    let (report, sent) = during(&session, script, "run make", |aim| async move {
        let mut message = note();
        message.text = next;
        aim.provider
            .steer_turn(&aim.thread_id, &aim.run_id, &message, &[])
            .await
            .unwrap()
    })
    .await;
    assert_eq!(sent, SteerDelivery::Accepted);
    assert_eq!(report.said(), ["started", "heard"]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

/// A prompt that makes the mock play `steps`.
fn script_of(steps: &[Value]) -> String {
    format!("script:{}", json!(steps))
}

#[tokio::test]
async fn a_sub_agent_no_message_names_gets_a_row_of_its_own() {
    let script = script([
        vec![announced(ROOT, "lost", json!({"cancel": {}}))],
        vec![command("lost", "make", "completed")],
        vec![announced("lost", "below", json!({}))],
        vec![says("below", "here")],
        vec![
            idle("lost", "below", "end_turn"),
            idle(ROOT, "lost", "end_turn"),
            answered(),
        ],
    ]);
    let report = Session::new(claude()).play(script).await;
    assert_eq!(
        report.outline(),
        [
            "tool lost (completed)",
            "  tool run make (completed)",
            "  tool below (completed)",
            "    said here (completed)",
        ]
    );
}

#[tokio::test]
async fn what_a_sub_agent_asks_is_shown_under_its_launch() {
    let asks = json!({"jsonrpc": "2.0", "id": 40, "method": "session/request_permission",
    "params": {"sessionId": "one",
        "toolCall": {"toolCallId": "make", "title": "run make"},
        "options": [{"optionId": "yes", "kind": "allow_once", "name": "Allow"}]}});
    let script = script([
        launched(ROOT, "one").into(),
        vec![asks, json!({"await": 1})],
        vec![idle(ROOT, "one", "end_turn"), answered()],
    ]);
    let report = Session::new(claude()).play(script).await;
    assert_eq!(report.askers(), [Some("launch one")]);
}

#[tokio::test]
async fn a_report_of_a_session_nobody_announced_is_not_the_agents() {
    let script = script([vec![
        says("elsewhere", "not ours"),
        says(ROOT, "mine"),
        answered(),
    ]]);
    let report = Session::new(claude()).play(script).await;
    assert_eq!(report.said(), ["mine"]);
    assert_eq!(report.outline(), Vec::<String>::new());
}

#[tokio::test]
async fn a_sub_agent_of_an_earlier_turn_is_known_when_it_works_again() {
    let session = Session::new(claude());
    let first = script([
        launched(ROOT, "one").into(),
        vec![idle(ROOT, "one", "end_turn"), answered()],
    ]);
    session.play(first).await;
    // Only what changed is told of it now.
    let report = update(
        ROOT,
        json!({"sessionUpdate": "subagent_update", "sessionId": "one",
               "state": {"state": "running"}}),
    );
    let again = script([
        vec![report, command("one", "make", "pending")],
        vec![json!({"await": 1})],
        vec![idle(ROOT, "one", "cancelled"), answered()],
    ]);
    let (report, stopped) = during(&session, again, "run make", |aim| async move {
        aim.stop("one").await.unwrap()
    })
    .await;
    assert_eq!(stopped, SteerDelivery::Accepted);
    assert_eq!(
        report.outline(),
        ["tool one (cancelled)", "  tool run make (cancelled)"]
    );
}

#[tokio::test]
async fn an_earlier_turns_sub_agents_do_not_keep_a_later_turn_open() {
    let session = Session::new(claude());
    let first = script([
        launched(ROOT, "one").into(),
        vec![idle(ROOT, "one", "end_turn"), answered()],
    ]);
    session.play(first).await;
    // The agent has yet to say that it is idle, which no sub-agent waits on.
    let later = script([vec![state("running"), says(ROOT, "hi"), answered()]]);
    let report = session.play(later).await;
    assert_eq!(report.said(), ["hi"]);
}

#[tokio::test]
async fn the_agent_is_told_that_its_sub_agent_sessions_are_followed() {
    let script = script([vec![says(ROOT, "$CLIENT"), answered()]]);
    let report = Session::new(claude()).play(script).await;
    assert_eq!(report.said(), ["follows: true, state: true"]);
}

/// A request the agent makes of the client, which it waits for.
fn asks(method: &str, params: Value) -> [Value; 2] {
    [
        json!({"jsonrpc": "2.0", "id": 41, "method": method, "params": params}),
        json!({"await": 1}),
    ]
}

#[tokio::test]
async fn the_turn_waits_for_what_the_agent_does_once_its_sub_agents_are_done() {
    let file = std::env::temp_dir().join("meridian-no-such-file");
    let read = json!({"sessionId": ROOT, "path": file});
    let script = script([
        vec![state("running")],
        launched(ROOT, "one").into(),
        vec![answered(), idle(ROOT, "one", "end_turn")],
        // Nobody is at work by the look of the sessions, and the agent is not
        // done: it answers only after a word from the client.
        asks("fs/read_text_file", read).into(),
        vec![state_of("one", "idle"), says(ROOT, "all done")],
        vec![state("idle")],
    ]);
    let report = Session::new(claude()).play(script).await;
    assert_eq!(report.said(), ["all done"]);
}

#[tokio::test]
async fn a_question_from_a_sub_agent_is_asked_under_its_launch() {
    let question = json!({"sessionId": "one", "mode": "form", "message": "Which one?",
        "requestedSchema": {"type": "object", "properties": {
            "db": {"type": "string", "title": "Database"}}}});
    let script = script([
        launched(ROOT, "one").into(),
        asks("elicitation/create", question).into(),
        vec![idle(ROOT, "one", "end_turn"), answered()],
    ]);
    let report = Session::new(claude()).play(script).await;
    assert_eq!(report.asked[0].1, ProviderRequestKind::UserInput);
    assert_eq!(report.askers(), [Some("launch one")]);
}

#[tokio::test]
async fn a_steer_that_restarts_the_prompt_keeps_the_sub_agents_at_work() {
    let script = script([
        launched(ROOT, "one").into(),
        vec![command("one", "make", "pending"), says("one", "on it")],
        // The mock does not steer, so the prompt is cancelled and sent anew.
        vec![json!({"await": 1})],
        vec![json!({"jsonrpc": "2.0", "id": "$PROMPT", "result": {"stopReason": "cancelled"}})],
    ]);
    let next = script_of(&[
        says("one", " still here"),
        idle(ROOT, "one", "end_turn"),
        json!({"jsonrpc": "2.0", "id": "$PROMPT", "result": {"stopReason": "end_turn"}}),
    ]);
    let session = Session::new(claude());
    let (report, sent) = during(&session, script, "run make", |aim| async move {
        let mut message = note();
        message.text = next;
        aim.provider
            .steer_turn(&aim.thread_id, &aim.run_id, &message, &[])
            .await
            .unwrap()
    })
    .await;
    assert_eq!(sent, SteerDelivery::Accepted);
    assert_eq!(
        report.outline(),
        [
            "tool launch one (completed)",
            "  tool run make (completed)",
            "  said on it still here (completed)",
        ]
    );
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
        // What `two` has open is left to its own end to close.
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
async fn a_failed_sub_agent_fails_the_calls_it_left_open() {
    let script = script([
        launched(ROOT, "one").into(),
        vec![command("one", "make", "pending")],
        vec![idle(ROOT, "one", "refusal"), answered()],
    ]);
    let report = Session::new(claude()).play(script).await;
    assert_eq!(
        report.outline(),
        ["tool launch one (failed)", "  tool run make (failed)"]
    );
}

#[tokio::test]
async fn a_sub_agent_that_has_not_started_is_not_shown() {
    let waiting = update(
        ROOT,
        json!({"sessionUpdate": "subagent_update", "sessionId": "one", "title": "one",
               "state": {"state": "idle"}}),
    );
    let script = script([vec![waiting, says(ROOT, "hi"), answered()]]);
    let report = Session::new(claude()).play(script).await;
    assert_eq!(report.outline(), [""; 0]);
}

#[tokio::test]
async fn a_later_message_to_a_sub_agent_does_not_move_it() {
    let tell = |call: &str| {
        update(
            ROOT,
            json!({"sessionUpdate": "session_message", "messageId": call,
                   "senderSessionId": ROOT, "recipientSessionId": "one"}),
        )
    };
    let [call, announced, message, returned] = launched(ROOT, "one");
    let script = script([
        // A message no call is named after ties the session to none.
        vec![call, announced, tell("unknown"), message, returned],
        vec![command(ROOT, "send", "completed"), tell("send")],
        vec![
            says("one", "got it"),
            idle(ROOT, "one", "end_turn"),
            answered(),
        ],
    ]);
    let report = Session::new(claude()).play(script).await;
    assert_eq!(
        report.outline(),
        [
            "tool launch one (completed)",
            "  said got it (completed)",
            "tool run send (completed)",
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
    // The agent had finished when the cancellation reached it.
    let script = script([vec![says(ROOT, "done"), json!({"await": 1}), answered()]]);
    let report = Session::new(claude())
        .stop(script, |event| {
            matches!(event, ProviderEvent::AssistantDelta { .. })
        })
        .await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}
