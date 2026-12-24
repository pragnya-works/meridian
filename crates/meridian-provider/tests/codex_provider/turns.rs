use super::{Spec, assistant_text, finished, items, provider, run_turn};
use meridian_core::domain::{
    ContextUsage, PermissionDecision, ProviderRequestKind, RuntimeMode, TurnItemKind,
    TurnItemStatus,
};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::ProviderEvent;

#[tokio::test]
async fn turn_streams_message_reasoning_plan_and_command() {
    let outcome = run_turn(&provider(), Spec::new("hello")).await;
    let events = &outcome.events;
    assert!(matches!(events[0], ProviderEvent::TurnStarted { .. }));
    assert_eq!(
        assistant_text(events),
        "codex mock: hello [approval=never sandbox=dangerFullAccess thread=thr-1]"
    );
    let timings = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::AssistantDelta { stream_timing, .. } => Some(*stream_timing),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [Some(first), None] = timings.as_slice() else {
        panic!("expected one timed delta and an untimed suffix from item/completed");
    };
    assert_eq!(first.elapsed_ms, 0);
    assert_eq!(first.first_chunk_bytes, first.streamed_bytes);
    assert_eq!(finished(events), (TerminalRunStatus::Completed, None));
    assert!(matches!(
        events.last(),
        Some(ProviderEvent::TurnFinished { .. })
    ));

    let reasoning = items(events, TurnItemKind::Reasoning);
    let streamed = reasoning
        .iter()
        .filter(|item| item.3)
        .filter_map(|item| item.2.clone())
        .collect::<String>();
    assert_eq!(streamed, "Planning\n\ncarefully");
    assert_eq!(
        reasoning.last().unwrap(),
        &(
            TurnItemStatus::Completed,
            None,
            Some("Planning\n\ncarefully".to_owned()),
            false
        )
    );

    let plan = items(events, TurnItemKind::Plan);
    assert_eq!(
        plan[0].2.as_deref(),
        Some("[x] Inspect workspace\n[~] Answer")
    );

    let commands = items(events, TurnItemKind::ToolCall);
    assert_eq!(commands.len(), 2);
    assert_eq!(commands[0].0, TurnItemStatus::Streaming);
    assert_eq!(commands[1].0, TurnItemStatus::Completed);
    assert_eq!(commands[1].1.as_deref(), Some("ls"));
    assert_eq!(commands[1].2.as_deref(), Some("Cargo.toml\n"));

    let usage = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::ContextUsage { usage, .. } => Some(*usage),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        usage,
        [ContextUsage::new(30_000, Some(258_400))],
        "the latest request sizes the context, not the thread total"
    );
}

#[tokio::test]
async fn runtime_modes_map_to_codex_policies() {
    let provider = provider();
    for (mode, expected) in [
        (
            RuntimeMode::ApprovalRequired,
            "approval=untrusted sandbox=readOnly",
        ),
        (
            RuntimeMode::AutoAcceptEdits,
            "approval=untrusted sandbox=workspaceWrite",
        ),
        (
            RuntimeMode::Auto,
            "approval=on-request sandbox=workspaceWrite",
        ),
    ] {
        let outcome = run_turn(
            &provider,
            Spec {
                runtime_mode: mode,
                ..Spec::new("hi")
            },
        )
        .await;
        let text = assistant_text(&outcome.events);
        assert!(text.contains(expected), "{text}");
    }
}

#[tokio::test]
async fn command_approval_is_surfaced_and_decisions_are_forwarded() {
    let provider = provider();
    for (decision, expected) in [
        (PermissionDecision::Accept, "decision=accept"),
        (
            PermissionDecision::AcceptForSession,
            "decision=acceptForSession",
        ),
        (PermissionDecision::Decline, "decision=decline"),
    ] {
        let outcome = run_turn(
            &provider,
            Spec {
                runtime_mode: RuntimeMode::ApprovalRequired,
                decision,
                ..Spec::new("approve")
            },
        )
        .await;
        assert!(assistant_text(&outcome.events).starts_with(expected));
        let permission = &outcome.permissions[0];
        assert_eq!(permission.kind, ProviderRequestKind::Command);
        assert_eq!(permission.prompt, "Run `rm -rf build`: cleans the build");
        assert!(outcome.events.iter().any(|event| matches!(
            event,
            ProviderEvent::PermissionRequested {
                kind: ProviderRequestKind::Command,
                ..
            }
        )));
    }
}

#[tokio::test]
async fn cancelling_an_approval_ends_the_turn_as_cancelled() {
    let outcome = run_turn(
        &provider(),
        Spec {
            runtime_mode: RuntimeMode::ApprovalRequired,
            decision: PermissionDecision::Cancel,
            ..Spec::new("approve")
        },
    )
    .await;
    assert_eq!(finished(&outcome.events).0, TerminalRunStatus::Cancelled);
    let commands = items(&outcome.events, TurnItemKind::ToolCall);
    assert_eq!(commands.last().unwrap().0, TurnItemStatus::Cancelled);
}

#[tokio::test]
async fn file_changes_carry_diffs_and_auto_accept_with_edit_mode() {
    let provider = provider();
    let asked = run_turn(
        &provider,
        Spec {
            runtime_mode: RuntimeMode::ApprovalRequired,
            ..Spec::new("patch")
        },
    )
    .await;
    let permission = &asked.permissions[0];
    assert_eq!(permission.kind, ProviderRequestKind::FileChange);
    assert_eq!(permission.prompt, "Apply changes to src/lib.rs");
    let payload = permission.payload.as_ref().unwrap();
    assert_eq!(payload["changes"][0]["diff"], "-a\n+b\n");
    assert_eq!(payload["changes"][0]["kind"], "update");

    let auto = run_turn(
        &provider,
        Spec {
            runtime_mode: RuntimeMode::AutoAcceptEdits,
            decision: PermissionDecision::Decline,
            ..Spec::new("patch")
        },
    )
    .await;
    assert!(auto.permissions.is_empty());
    assert!(assistant_text(&auto.events).starts_with("decision=accept"));
}
