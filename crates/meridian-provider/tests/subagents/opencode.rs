//! OpenCode's sub-agents, in the orders that are hard to get from OpenCode
//! itself. The messages are those of OpenCode 2.6.

use super::control::during;
use super::*;

const ROOT: &str = "$SESSION";

/// The mock as an OpenCode that steers, with `env` on top.
fn opencode(env: &[(&str, &str)]) -> Arc<dyn ProviderDriver> {
    let env = [("MOCK_OPENCODE", "1")]
        .iter()
        .chain(env)
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    Arc::new(AcpProvider::new(AcpProviderConfig {
        instance_id: "mock".into(),
        display_name: "OpenCode mock".into(),
        program: env!("CARGO_BIN_EXE_acp_mock_agent").into(),
        args: vec![],
        env,
        mcp_servers: json!([]),
    }))
}

fn steering(env: &[(&str, &str)]) -> Session {
    let env = [&[("MOCK_STEERING", "1")], env].concat();
    Session::new(opencode(&env))
}

fn session_update(update: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": "session/update",
           "params": {"sessionId": ROOT, "update": update}})
}

fn says(message: &str, text: &str) -> Value {
    let content = json!({"type": "text", "text": text});
    session_update(json!({"sessionUpdate": "agent_message_chunk",
                          "messageId": message, "content": content}))
}

/// The parent's call that launches a sub-agent, before it returns.
fn launches(call: &str, name: &str) -> Value {
    session_update(json!({"sessionUpdate": "tool_call", "toolCallId": call,
        "name": "subagent", "title": "subagent", "status": "pending",
        "rawInput": {"description": name}}))
}

/// The launch returns, and names the session it started.
fn launched(call: &str, child: &str) -> Value {
    session_update(
        json!({"sessionUpdate": "tool_call_update", "toolCallId": call,
        "status": "completed", "rawOutput": {"metadata": {"sessionID": child}},
        "content": [{"type": "content",
                     "content": {"type": "text", "text": "working in the background"}}]}),
    )
}

fn child_of(parent: &str, child: &str, name: &str, mut rest: Value) -> Value {
    rest["rootSessionId"] = json!(ROOT);
    rest["childSessionId"] = json!(child);
    rest["parentSessionId"] = json!(parent);
    rest["title"] = json!(name);
    json!({"jsonrpc": "2.0", "method": "opencode/session/child_update", "params": rest})
}

/// A status of the sub-agent `child`, which is called like its session.
fn status(child: &str, status: &str) -> Value {
    child_of(
        ROOT,
        child,
        child,
        json!({"type": "status", "status": status}),
    )
}

fn inside(child: &str, update: Value) -> Value {
    child_of(
        ROOT,
        child,
        child,
        json!({"type": "update", "update": update}),
    )
}

/// A command of `child`, named after it as OpenCode does.
fn command(child: &str, status: &str) -> Value {
    inside(
        child,
        json!({"sessionUpdate": "tool_call", "toolCallId": format!("{child}:x"),
               "title": format!("{child}: shell"), "status": status}),
    )
}

fn started(child: &str) -> [Value; 4] {
    let call = format!("call-{child}");
    [
        launches(&call, child),
        status(child, "created"),
        status(child, "running"),
        launched(&call, child),
    ]
}

fn answered() -> Value {
    acp::ends("end_turn")
}

/// The request's `n`th message from the client has come.
fn after(n: u64) -> Value {
    json!({"await": n})
}

fn script(parts: impl IntoIterator<Item = Vec<Value>>) -> Value {
    parts.into_iter().flatten().collect()
}

#[tokio::test]
async fn work_done_before_the_launch_returned_shows_below_it() {
    let report = steering(&[("MOCK_OPENCODE_BUSY", "1")])
        .play(json!([
            launches("call-alpha", "alpha"),
            status("alpha", "created"),
            status("alpha", "running"),
            command("alpha", "in_progress"),
            launched("call-alpha", "alpha"),
            command("alpha", "completed"),
            inside(
                "alpha",
                json!({"sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "Found it."}})
            ),
            says("m1", "Launched."),
            answered(),
            status("alpha", "completed"),
            // The parent is still busy with the report when first asked.
            after(1),
            says("m2", "All done."),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool alpha (completed)",
            "  tool shell (completed)",
            "  said Found it. (completed)",
        ]
    );
    assert_eq!(report.said(), ["Launched.", "All done."]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn a_sub_agent_that_ends_mid_sentence_does_not_split_the_reply() {
    let report = steering(&[])
        .play(script([
            started("alpha").into(),
            vec![
                says("m1", "Half a "),
                status("alpha", "completed"),
                says("m1", "sentence."),
                answered(),
            ],
        ]))
        .await;
    assert_eq!(report.said(), ["Half a sentence."]);
}

#[tokio::test]
async fn a_request_made_before_the_launch_returned_shows_under_its_sub_agent() {
    let asks = json!({"jsonrpc": "2.0", "id": 77, "method": "session/request_permission",
        "params": {"sessionId": ROOT,
            "toolCall": {"toolCallId": "beta:x", "title": "rm -r build", "kind": "execute",
                         "_meta": {"opencode/child-session": {"id": "beta"}}},
            "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"}]}});
    let report = steering(&[])
        .play(json!([
            launches("call-alpha", "alpha"),
            launches("call-beta", "beta"),
            status("beta", "running"),
            asks,
            after(1),
            launched("call-beta", "beta"),
            launched("call-alpha", "alpha"),
            status("beta", "completed"),
            answered(),
        ]))
        .await;
    assert_eq!(report.askers(), [Some("beta")]);
    // The row it was shown under is the launch's own, not a second one.
    let rows = report.outline();
    assert_eq!(
        rows.iter().filter(|row| row.contains("beta")).count(),
        1,
        "{rows:#?}"
    );
}

#[tokio::test]
async fn a_stop_closes_those_below_first_and_holds_if_one_starts_over() {
    let session = steering(&[]);
    let play = script([
        started("alpha").into(),
        vec![
            inside(
                "alpha",
                json!({"sessionUpdate": "tool_call", "toolCallId": "alpha:l",
                "name": "subagent", "title": "alpha: subagent", "status": "in_progress"}),
            ),
            child_of(
                "alpha",
                "deep",
                "deep",
                json!({"type": "status", "status": "running"}),
            ),
            inside(
                "alpha",
                json!({"sessionUpdate": "tool_call_update",
                "toolCallId": "alpha:l", "status": "completed",
                "rawOutput": {"metadata": {"sessionID": "deep"}}}),
            ),
            command("alpha", "in_progress"),
            // Two closes, the grandchild's first.
            after(2),
            child_of(
                "alpha",
                "deep",
                "deep",
                json!({"type": "status", "status": "interrupted"}),
            ),
            // The sub-agent goes on to hear of it, and is closed again.
            status("alpha", "running"),
            after(3),
            status("alpha", "interrupted"),
            answered(),
            says("m1", "$RECEIVED"),
        ],
    ]);
    let (report, stopped) = during(&session, play, "shell", |aim| async move {
        aim.stop("alpha").await
    })
    .await;
    assert_eq!(stopped.unwrap(), SteerDelivery::Accepted);
    let heard: Vec<Value> = serde_json::from_str(report.said()[0]).unwrap();
    assert_eq!(
        heard,
        [
            json!({"close": "deep"}),
            json!({"close": "alpha"}),
            json!({"close": "alpha"}),
        ]
    );
    assert!(
        report.outline()[0].ends_with("(cancelled)"),
        "{:#?}",
        report.outline()
    );
}

#[tokio::test]
async fn a_close_that_is_refused_is_reported() {
    let session = steering(&[("MOCK_CLOSE_FAILS", "1")]);
    let play = script([
        started("alpha").into(),
        vec![
            command("alpha", "in_progress"),
            says("m1", "Working."),
            status("alpha", "completed"),
            answered(),
        ],
    ]);
    let (_, stopped) = during(&session, play, "shell", |aim| async move {
        aim.stop("alpha").await
    })
    .await;
    // The script ends on its own, so the refusal is all that is left to see.
    let refused = match stopped {
        Err(error) => error.to_string(),
        Ok(delivery) => format!("{delivery:?}"),
    };
    assert!(
        refused.contains("cannot close") || refused == "Unavailable",
        "{refused}"
    );
}

#[tokio::test]
async fn a_message_resumes_the_sub_agent_and_steers_it() {
    let session = steering(&[]);
    let play = script([
        started("alpha").into(),
        vec![
            command("alpha", "in_progress"),
            after(2),
            status("alpha", "completed"),
            says("m1", "$RECEIVED"),
            answered(),
        ],
    ]);
    let (report, told) = during(&session, play, "shell", |aim| async move {
        aim.tell("alpha", "use blue").await
    })
    .await;
    assert_eq!(told.unwrap(), SteerDelivery::Accepted);
    let heard: Vec<Value> = serde_json::from_str(report.said()[0]).unwrap();
    assert_eq!(
        heard,
        [
            json!({"resume": "alpha"}),
            json!({"steer": "alpha", "text": "use blue"}),
        ]
    );
}

#[tokio::test]
async fn an_opencode_that_cannot_steer_shows_and_stops_but_takes_no_message() {
    let session = Session::new(opencode(&[]));
    let play = script([
        started("alpha").into(),
        vec![
            command("alpha", "in_progress"),
            after(1),
            status("alpha", "interrupted"),
            answered(),
        ],
    ]);
    let (report, delivered) = during(&session, play, "shell", |aim| async move {
        let told = aim.tell("alpha", "hello").await;
        (told, aim.stop("alpha").await)
    })
    .await;
    assert_eq!(delivered.0.unwrap(), SteerDelivery::Unavailable);
    assert_eq!(delivered.1.unwrap(), SteerDelivery::Accepted);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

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
            // The close of the one still working.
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
    let report = session.play(play).await;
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
