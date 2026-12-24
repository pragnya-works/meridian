use super::{Session, acp, claude, codex, cx};
use meridian_core::domain::{ProviderRequestKind, RuntimeMode};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{ProviderEvent, SteerDelivery};
use serde_json::json;

#[tokio::test]
async fn codex_sub_agents_that_run_at_once_stay_apart() {
    let report = Session::new(codex())
        .play(json!([
            cx::collab(false, "s1", "spawnAgent", &[]),
            cx::collab(true, "s1", "spawnAgent", &["t1"]),
            cx::started("t1", "u1"),
            cx::collab(false, "s2", "spawnAgent", &[]),
            cx::collab(true, "s2", "spawnAgent", &["t2"]),
            cx::started("t2", "u2"),
            cx::item("t1", "u1", true, json!({"type": "userMessage", "id": "p1"})),
            cx::collab(false, "w1", "wait", &["t1", "t2"]),
            cx::notify(
                "t1",
                "u1",
                "item/agentMessage/delta",
                json!({"itemId": "m", "delta": "One "})
            ),
            cx::notify(
                "t2",
                "u2",
                "item/agentMessage/delta",
                json!({"itemId": "m", "delta": "Two "})
            ),
            cx::notify(
                "$ROOT",
                "$TURN",
                "item/agentMessage/delta",
                json!({"itemId": "m", "delta": "Root "})
            ),
            cx::said("t1", "u1", "m", "One done"),
            cx::command("t2", "u2", "ls", "inProgress"),
            cx::command("t2", "u2", "ls", "completed"),
            cx::said("t2", "u2", "m", "Two done"),
            cx::usage("t1", "u1"),
            cx::usage("$ROOT", "$TURN"),
            cx::notify(
                "t1",
                "u1",
                "turn/plan/updated",
                json!({"plan": [{"step": "Read", "status": "completed"}]})
            ),
            cx::ended("t1", "u1", "completed"),
            cx::notify(
                "t1",
                "u1",
                "item/agentMessage/delta",
                json!({"itemId": "x", "delta": "late"})
            ),
            cx::ended("t2", "u2", "completed"),
            cx::collab(true, "w1", "wait", &["t1", "t2"]),
            cx::said("$ROOT", "$TURN", "m", "Root done"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to agent (completed)",
            "  said One done (completed)",
            "  plan [x] Read (streaming)",
            "tool Delegate to agent (completed)",
            "  said Two done (completed)",
            "  tool run ls (completed)",
            "tool Wait for agents (completed)",
        ]
    );
    assert_eq!(report.said(), ["Root done"]);
    assert_eq!(report.usage_reports, 1);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn a_nested_codex_sub_agent_asks_and_is_answered() {
    let patch = json!({"type": "fileChange", "id": "patch", "status": "inProgress",
        "changes": [{"path": "/work/notes.txt", "kind": {"type": "update"}, "diff": "+hi"}]});
    let mut asks_patch = cx::notify(
        "writer",
        "wt",
        "item/fileChange/requestApproval",
        json!({"itemId": "patch"}),
    );
    asks_patch["id"] = json!(41);
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "relay", "relay"),
        cx::started("relay", "rt"),
        cx::spawned("relay", "rt", "writer", "relay/writer"),
        cx::started("writer", "wt"),
        cx::command("writer", "wt", "make", "inProgress"),
        cx::asks("writer", "wt", "make"),
        {"await": 1},
        cx::command("writer", "wt", "make", "completed"),
        cx::item("writer", "wt", false, patch),
        asks_patch,
        {"await": 2},
        cx::activity("relay", "rt", "done-writer", "completed", "writer"),
        cx::ended("writer", "wt", "completed"),
        cx::activity("relay", "rt", "note", "interacted", "$ROOT"),
        cx::ended("relay", "rt", "completed"),
        cx::said("$ROOT", "$TURN", "m", "$RECEIVED"),
        cx::ended("$ROOT", "$TURN", "completed"),
    ]);
    for (mode, asked) in [
        (
            RuntimeMode::ApprovalRequired,
            vec!["Run `run make`", "Apply changes to /work/notes.txt"],
        ),
        (RuntimeMode::AutoAcceptEdits, vec!["Run `run make`"]),
        (RuntimeMode::FullAccess, vec![]),
    ] {
        let mut session = Session::new(codex());
        session.mode = mode;
        let report = session.play(script.clone()).await;
        let prompts: Vec<&str> = report.asked.iter().map(|asked| asked.2.as_str()).collect();
        assert_eq!(prompts, asked);
        assert!(
            report
                .askers()
                .iter()
                .all(|asker| *asker == Some("Delegate to writer"))
        );
        assert_eq!(
            report.said()[0].matches(r#""decision":"accept""#).count(),
            2
        );
        assert_eq!(
            report.outline(),
            [
                "tool Delegate to relay (completed)",
                "  tool Delegate to writer (completed)",
                "    tool run make (completed)",
                "    tool Edit /work/notes.txt (completed)",
                "  tool Message $ROOT (completed)"
                    .replace("$ROOT", "thr-1")
                    .as_str(),
            ]
        );
    }
}

#[tokio::test]
async fn a_codex_sub_agent_can_ask_a_question() {
    let mut question = cx::notify(
        "child",
        "ct",
        "item/tool/requestUserInput",
        json!({
        "itemId": "q", "questions": [{"id": "db", "header": "Database", "question": "Which one?",
        "isOther": false, "isSecret": false, "options": [{"label": "SQLite", "description": ""}]}]}),
    );
    question["id"] = json!(42);
    let report = Session::new(codex())
        .play(json!([
            cx::spawned("$ROOT", "$TURN", "child", "helper"),
            cx::started("child", "ct"),
            question,
            {"await": 1},
            cx::notify("child", "ct", "serverRequest/resolved", json!({"requestId": 42})),
            cx::ended("child", "ct", "completed"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert_eq!(report.asked[0].1, ProviderRequestKind::UserInput);
    assert_eq!(report.askers(), [Some("Delegate to helper")]);
}

#[tokio::test]
async fn a_failed_codex_sub_agent_fails_its_launch_and_not_the_turn() {
    let mut failed = cx::ended("child", "ct", "failed");
    failed["params"]["turn"]["error"] = json!({"message": "out of quota"});
    let report = Session::new(codex())
        .play(json!([
            cx::spawned("$ROOT", "$TURN", "child", "helper"),
            cx::started("child", "ct"),
            cx::command("child", "ct", "make", "inProgress"),
            cx::notify(
                "child",
                "ct",
                "error",
                json!({"error": {"message": "retry"}, "willRetry": true})
            ),
            failed,
            cx::said("$ROOT", "$TURN", "m", "It failed."),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to helper (failed)",
            "  tool run make (failed)",
            "  error out of quota (failed)",
        ]
    );
    assert_eq!(report.said(), ["It failed."]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn a_codex_sub_agent_continues_in_a_later_turn() {
    let session = Session::new(codex());
    session
        .play(json!([
            cx::collab(true, "s1", "spawnAgent", &["t1"]),
            cx::collab(true, "s2", "spawnAgent", &["t2"]),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    let report = session
        .play(json!([
            cx::collab(true, "r", "resumeAgent", &["t1"]),
            cx::collab(true, "i", "sendInput", &["t1"]),
            cx::started("t1", "u3"),
            cx::said("t1", "u3", "m", "Continued."),
            cx::ended("t1", "u3", "completed"),
            cx::said("t2", "u2", "m", "Still going."),
            cx::ended("t2", "u2", "completed"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool Resume agent (completed)",
            "  said Continued. (completed)",
            "tool Message agent (completed)",
            "tool Sub-agent (completed)",
            "  said Still going. (completed)",
        ]
    );
}

#[tokio::test]
async fn stopping_a_codex_turn_stops_its_sub_agents() {
    let report = Session::new(codex())
        .stop(
            json!([
                cx::spawned("$ROOT", "$TURN", "done", "done"),
                cx::started("done", "dt"),
                cx::ended("done", "dt", "completed"),
                cx::spawned("$ROOT", "$TURN", "busy", "busy"),
                cx::started("busy", "bt"),
                cx::spawned("$ROOT", "$TURN", "slow", "slow"),
                cx::command("busy", "bt", "make", "inProgress"),
                {"await": 2},
                cx::started("slow", "st"),
                {"await": 3},
                cx::said("$ROOT", "$TURN", "m", "$RECEIVED"),
                cx::ended("busy", "bt", "interrupted"),
                cx::ended("$ROOT", "$TURN", "interrupted"),
            ]),
            works,
        )
        .await;
    let received = report.said().concat();
    for thread in ["thr-1", "busy", "slow"] {
        assert_eq!(
            received.matches(&format!(r#""{thread}""#)).count(),
            1,
            "{received}"
        );
    }
    assert!(!received.contains("done"), "{received}");
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to done (completed)",
            "tool Delegate to busy (cancelled)",
            "  tool run make (cancelled)",
            "tool Delegate to slow (cancelled)",
        ]
    );
    assert_eq!(report.outcome, Some(TerminalRunStatus::Interrupted));
}

#[tokio::test]
async fn a_thread_codex_never_introduced_is_still_refused() {
    let report = Session::new(codex())
        .play(json!([
            cx::said("stranger", "s", "m", "Not yours."),
            cx::asks("stranger", "s", "rm"),
            {"await": 1},
            cx::said("$ROOT", "$TURN", "m", "$RECEIVED"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert!(report.asked.is_empty() && report.items.is_empty());
    assert!(report.said().concat().contains("no active Meridian turn"));
}

#[tokio::test]
async fn a_codex_turn_lasts_until_its_sub_agents_are_done() {
    let report = Session::new(codex())
        .play(json!([
            cx::spawned("$ROOT", "$TURN", "child", "helper"),
            cx::started("child", "ct"),
            cx::said("$ROOT", "$TURN", "m", "Launched."),
            cx::ended("$ROOT", "$TURN", "completed"),
            cx::command("child", "ct", "make", "inProgress"),
            cx::asks("child", "ct", "make"),
            {"await": 1},
            cx::command("child", "ct", "make", "completed"),
            cx::said("child", "ct", "m", "$RECEIVED"),
            cx::ended("child", "ct", "completed"),
        ]))
        .await;
    assert_eq!(report.askers(), [Some("Delegate to helper")]);
    let outline = report.outline();
    assert_eq!(
        outline[..2],
        [
            "tool Delegate to helper (completed)",
            "  tool run make (completed)"
        ]
    );
    assert!(
        outline[2].contains(r#""decision":"accept""#),
        "{}",
        outline[2]
    );
    assert_eq!(report.said(), ["Launched."]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

fn works(event: &ProviderEvent) -> bool {
    matches!(event, ProviderEvent::TurnItemUpdate { title: Some(title), .. } if title == "run make")
}

#[tokio::test]
async fn stopping_after_the_reply_stops_only_the_sub_agents() {
    let session = Session::new(codex());
    let report = session
        .stop(
            json!([
                cx::spawned("$ROOT", "$TURN", "child", "helper"),
                cx::started("child", "ct"),
                cx::said("$ROOT", "$TURN", "m", "Launched."),
                cx::ended("$ROOT", "$TURN", "completed"),
                cx::command("child", "ct", "make", "inProgress"),
            ]),
            works,
        )
        .await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Interrupted));
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to helper (cancelled)",
            "  tool run make (cancelled)"
        ]
    );
    let received = session
        .play(json!([
            {"await": 1},
            cx::said("$ROOT", "$TURN", "m", "$RECEIVED"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await
        .said()
        .concat();
    assert_eq!(received, r#"[{"interrupt":"child"}]"#);
}

#[tokio::test]
async fn a_message_after_the_reply_reaches_codex_while_sub_agents_work() {
    let session = Session::new(codex());
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "child", "helper"),
        cx::started("child", "ct"),
        cx::said("$ROOT", "$TURN", "m", "Launched."),
        cx::ended("$ROOT", "$TURN", "completed"),
        cx::command("child", "ct", "make", "inProgress"),
    ]);
    let mut message = session.request(String::new()).prompt;
    message.text = format!(
        "script:{}",
        json!([
            cx::said("$ROOT", "$TURN", "m2", "Noted."),
            cx::command("child", "ct", "make", "completed"),
            cx::ended("child", "ct", "completed"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ])
    );
    let (sent, delivery) = tokio::sync::oneshot::channel();
    let mut sent = Some(sent);
    let report = session
        .play_with(script, |event, run_id| {
            if let Some(sent) = sent.take_if(|_| works(event)) {
                let (provider, thread_id, run_id, message) = (
                    session.provider.clone(),
                    session.thread_id.clone(),
                    run_id.clone(),
                    message.clone(),
                );
                tokio::spawn(async move {
                    let delivery = provider
                        .steer_turn(&thread_id, &run_id, &message, &[])
                        .await;
                    let _ = sent.send(delivery);
                });
            }
        })
        .await;
    assert_eq!(delivery.await.unwrap().unwrap(), SteerDelivery::Accepted);
    assert_eq!(report.said(), ["Launched.", "Noted."]);
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to helper (completed)",
            "  tool run make (completed)"
        ]
    );
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn a_closed_codex_sub_agent_does_not_hold_the_turn() {
    let report = Session::new(codex())
        .play(json!([
            cx::spawned("$ROOT", "$TURN", "child", "helper"),
            cx::started("child", "ct"),
            cx::ended("$ROOT", "$TURN", "completed"),
            {"method": "thread/closed", "params": {"threadId": "child"}},
        ]))
        .await;
    assert_eq!(report.outline(), ["tool Delegate to helper (cancelled)"]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn an_approval_the_agent_takes_back_is_closed_during_the_turn() {
    for (provider, script) in [
        (
            claude(),
            json!([
                acp::asks(None, "make", "execute"),
                {"jsonrpc": "2.0", "method": "$/cancel_request", "params": {"requestId": 77}},
                acp::ends("end_turn"),
            ]),
        ),
        (
            codex(),
            json!([
                cx::spawned("$ROOT", "$TURN", "child", "helper"),
                cx::started("child", "ct"),
                cx::asks("child", "ct", "make"),
                cx::ended("child", "ct", "interrupted"),
                cx::notify(
                    "child",
                    "ct",
                    "serverRequest/resolved",
                    json!({"requestId": 40})
                ),
                cx::ended("$ROOT", "$TURN", "completed"),
            ]),
        ),
    ] {
        let mut session = Session::new(provider);
        session.decision = None;
        let report = session.play(script).await;
        assert_eq!((report.asked.len(), report.withdrawn), (1, 1));
        assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    }
}

#[tokio::test]
async fn an_answered_approval_is_not_taken_back() {
    let report = Session::new(codex())
        .play(json!([
            cx::asks("$ROOT", "$TURN", "make"),
            {"await": 1},
            cx::notify("$ROOT", "$TURN", "serverRequest/resolved", json!({"requestId": 40})),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert_eq!((report.asked.len(), report.withdrawn), (1, 0));
}
