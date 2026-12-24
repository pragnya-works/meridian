use super::{Session, acp, claude, codex, cx};
use meridian_core::domain::{PermissionDecision, ProviderRequestKind, RuntimeMode, TurnItemKind};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{ProviderEvent, SteerDelivery};
use serde_json::{Value, json};

#[tokio::test]
async fn claude_sub_agents_that_run_at_once_stay_apart() {
    let (one, two) = (Some("a1"), Some("a2"));
    let report = Session::new(claude())
        .play(json!([
            acp::says(None, "I will "),
            acp::calls(None, "a1", "Explore the lexer"),
            acp::calls(None, "a2", "Explore the parser"),
            acp::thinks(None, "Waiting"),
            acp::thinks(one, "Where "),
            acp::says(two, "The parser "),
            acp::thinks(one, "is it?"),
            acp::calls(one, "c1", "Read lexer.rs"),
            acp::says(two, "is small."),
            acp::thinks(None, " for them"),
            acp::call_ends("c1"),
            acp::says(one, "Found it."),
            acp::update(
                one,
                json!({"sessionUpdate": "plan", "entries": [
                {"content": "Read", "status": "completed"}]})
            ),
            acp::call_ends("a1"),
            acp::call_ends("a2"),
            acp::says(None, "Both are done."),
            acp::ends("end_turn"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool Explore the lexer (completed)",
            "  thought Where is it? (completed)",
            "  tool Read lexer.rs (completed)",
            "  said Found it. (completed)",
            "  plan [x] Read (streaming)",
            "tool Explore the parser (completed)",
            "  said The parser is small. (completed)",
            "thought Waiting for them (completed)",
        ]
    );
    assert_eq!(report.said(), ["I will ", "Both are done."]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn a_claude_sub_agent_does_not_cut_the_reply_in_two() {
    let report = Session::new(claude())
        .play(json!([
            acp::calls(None, "a1", "Run in the background"),
            acp::call_ends("a1"),
            acp::says(None, "While that "),
            acp::says(Some("a1"), "Working."),
            acp::calls(Some("a1"), "c1", "List files"),
            acp::says(None, "runs, hello."),
            acp::ends("end_turn"),
        ]))
        .await;
    assert_eq!(report.said(), ["While that runs, hello."]);
    assert_eq!(
        report.outline(),
        [
            "tool Run in the background (completed)",
            "  said Working. (completed)",
            "  tool List files (streaming)",
        ]
    );
}

#[tokio::test]
async fn claude_sub_agents_nest_and_unknown_launches_get_a_row() {
    let report = Session::new(claude())
        .play(json!([
            acp::calls(None, "a1", "Outer"),
            acp::calls(Some("a1"), "a2", "Inner"),
            acp::says(Some("a2"), "Deep."),
            acp::says(Some("gone"), "Still here."),
            acp::calls(Some("gone"), "c1", "Read notes"),
            acp::says(Some("late"), "Early."),
            acp::calls(None, "late", "Late launch"),
            acp::call_ends("late"),
            acp::ends("end_turn"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool Outer (streaming)",
            "  tool Inner (streaming)",
            "    said Deep. (streaming)",
            "tool Sub-agent (streaming)",
            "  said Still here. (completed)",
            "  tool Read notes (streaming)",
            "tool Late launch (completed)",
            "  said Early. (completed)",
        ]
    );
    assert!(report.said().is_empty());
}

#[tokio::test]
async fn a_tag_that_names_no_launch_leaves_work_with_the_agent() {
    let tagged = |tag: Value| {
        let mut call = acp::calls(None, "c", "Odd tag");
        call["params"]["update"]["_meta"] = json!({"claudeCode": {"parentToolUseId": tag}});
        call
    };
    for tag in [
        json!(""),
        json!(null),
        json!(7),
        json!({"id": "a"}),
        json!("c"),
    ] {
        let script = json!([tagged(tag), acp::says(None, "Hi"), acp::ends("end_turn")]);
        let report = Session::new(claude()).play(script).await;
        assert_eq!(report.outline(), ["tool Odd tag (streaming)"]);
        assert_eq!(report.said(), ["Hi"]);
    }
    let report = Session::new(claude())
        .play(json!([
            acp::calls(Some("b"), "a", "A"),
            acp::calls(Some("a"), "b", "B"),
            acp::ends("end_turn"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        ["tool B (streaming)", "  tool A (streaming)"]
    );
}

#[tokio::test]
async fn a_claude_sub_agent_asks_under_its_launch_in_every_access_mode() {
    use ProviderRequestKind::{Command, FileChange};
    let ask = |kind| {
        json!([
            acp::thinks(None, "Hm"),
            acp::calls(None, "a1", "Fix the build"),
            acp::thinks(None, "Next"),
            acp::asks(Some("a1"), "make", kind),
            {"await": 1},
            acp::thinks(None, " up"),
            acp::says(None, "$RECEIVED"),
            acp::ends("end_turn"),
        ])
    };
    for (mode, kind, asked) in [
        (RuntimeMode::ApprovalRequired, "execute", Some(Command)),
        (RuntimeMode::AutoAcceptEdits, "execute", Some(Command)),
        (RuntimeMode::ApprovalRequired, "edit", Some(FileChange)),
        (RuntimeMode::AutoAcceptEdits, "edit", None),
        (RuntimeMode::Auto, "execute", None),
        (RuntimeMode::FullAccess, "execute", None),
    ] {
        let mut session = Session::new(claude());
        session.mode = mode;
        let report = session.play(ask(kind)).await;
        let kinds = report.asked.iter().map(|asked| asked.1.clone());
        assert_eq!(
            kinds.collect::<Vec<_>>(),
            asked.iter().cloned().collect::<Vec<_>>()
        );
        assert!(
            report
                .askers()
                .iter()
                .all(|asker| *asker == Some("Fix the build"))
        );
        assert!(report.said()[0].contains(r#""optionId":"yes""#));
        assert_eq!(
            report.outline().last().unwrap(),
            "thought Next up (completed)"
        );
    }
    let mut session = Session::new(claude());
    session.decision = Some(PermissionDecision::Decline);
    let report = session.play(ask("execute")).await;
    assert!(report.said()[0].contains(r#""optionId":"no""#));
}

#[tokio::test]
async fn the_agents_own_request_names_no_sub_agent() {
    let report = Session::new(claude())
        .play(json!([
            acp::calls(None, "a1", "Explore"),
            acp::calls(None, "own", "Build"),
            acp::asks(Some("a1"), "own", "execute"),
            {"await": 1},
            acp::ends("end_turn"),
        ]))
        .await;
    assert_eq!(report.askers(), [None]);
}

#[tokio::test]
async fn an_approval_left_open_when_the_turn_ends_is_cancelled() {
    for (provider, first, second) in [
        (
            claude(),
            json!([
                acp::calls(None, "a1", "Background"),
                acp::asks(Some("a1"), "make", "execute"),
                acp::ends("end_turn"),
            ]),
            json!([{"await": 1}, acp::says(None, "$RECEIVED"), acp::ends("end_turn")]),
        ),
        (
            codex(),
            json!([
                cx::spawned("$ROOT", "$TURN", "child", "helper"),
                cx::started("child", "ct"),
                cx::asks("child", "ct", "cmd"),
                cx::ended("child", "ct", "completed"),
                cx::ended("$ROOT", "$TURN", "completed"),
            ]),
            json!([{"await": 1}, cx::said("$ROOT", "$TURN", "m", "$RECEIVED"),
                   cx::ended("$ROOT", "$TURN", "completed")]),
        ),
    ] {
        let mut session = Session::new(provider);
        session.decision = None;
        let report = session.play(first).await;
        assert_eq!(report.asked.len(), 1);
        assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
        let answer = session.play(second).await.said().concat();
        assert!(answer.contains("cancel"), "{answer}");
    }
}

#[tokio::test]
async fn steering_closes_what_claude_sub_agents_had_open() {
    let session = Session::new(claude());
    let message = |text: &str| session.request(text.to_owned()).prompt;
    let steer = message(&format!(
        "script:{}",
        json!([
            acp::says(Some("a1"), "Stopping."),
            acp::says(None, "Changed course."),
            acp::ends("end_turn"),
        ])
    ));
    let (sent, delivery) = tokio::sync::oneshot::channel();
    let mut sent = Some(sent);
    let script = json!([
        acp::calls(None, "a1", "Explore"),
        acp::calls(Some("a1"), "c1", "Read lexer.rs"),
        acp::says(Some("a1"), "Reading."),
        {"await": 1},
        acp::ends("cancelled"),
    ]);
    let report = session
        .play_with(script, |event, run_id| {
            let speaking = matches!(
                event,
                ProviderEvent::TurnItemUpdate {
                    kind: TurnItemKind::AssistantMessage,
                    ..
                }
            );
            if let Some(sent) = sent.take_if(|_| speaking) {
                let (provider, thread_id, run_id, steer) = (
                    session.provider.clone(),
                    session.thread_id.clone(),
                    run_id.clone(),
                    steer.clone(),
                );
                tokio::spawn(async move {
                    let _ = sent.send(provider.steer_turn(&thread_id, &run_id, &steer, &[]).await);
                });
            }
        })
        .await;
    assert_eq!(delivery.await.unwrap().unwrap(), SteerDelivery::Accepted);
    assert_eq!(
        report.outline(),
        [
            "tool Explore (cancelled)",
            "  tool Read lexer.rs (cancelled)",
            "  said Reading. (completed)",
            "tool Sub-agent (streaming)",
            "  said Stopping. (streaming)",
        ]
    );
    assert_eq!(report.said(), ["Changed course."]);
}
