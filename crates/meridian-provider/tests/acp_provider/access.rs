use super::steering::provider_config;
use super::{NeverAnswers, TurnSpec, assistant_text, provider, request, run_turn, run_turn_on};
use meridian_core::domain::{InteractionMode, RuntimeMode};
use meridian_core::ids::ThreadId;
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::acp::AcpProvider;
use meridian_provider::{ProviderDriver, ProviderEvent};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

#[tokio::test]
async fn interrupt_cancels_the_running_turn() {
    let provider = Arc::new(provider());
    let thread_id = ThreadId::new();
    let spec = TurnSpec::new("wait for cancel");
    let turn_request = request(&spec, thread_id.clone());
    let run_id = turn_request.run.id.clone();
    let (events, mut rx) = mpsc::channel(64);
    let turn = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn_request, events).await }
    });

    timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if matches!(event, ProviderEvent::AssistantDelta { .. }) {
                return;
            }
        }
        panic!("turn ended before streaming");
    })
    .await
    .unwrap();
    provider
        .interrupt_turn(thread_id, run_id)
        .await
        .expect("interrupt failed");

    let status = timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if let ProviderEvent::TurnFinished { status, .. } = event {
                return status;
            }
        }
        panic!("turn never finished");
    })
    .await
    .unwrap();
    assert_eq!(status, TerminalRunStatus::Interrupted);
    turn.await.unwrap().unwrap();
}

#[tokio::test]
async fn interrupt_while_awaiting_approval_cancels_the_permission() {
    let provider = Arc::new(provider());
    let thread_id = ThreadId::new();
    let spec = TurnSpec {
        runtime_mode: RuntimeMode::ApprovalRequired,
        ..TurnSpec::new("needs permission")
    };
    let mut turn_request = request(&spec, thread_id.clone());
    turn_request.permission_handler = Arc::new(NeverAnswers);
    let run_id = turn_request.run.id.clone();
    let (events, mut rx) = mpsc::channel(64);
    let turn = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn_request, events).await }
    });
    timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if matches!(event, ProviderEvent::PermissionRequested { .. }) {
                return;
            }
        }
    })
    .await
    .unwrap();
    provider.interrupt_turn(thread_id, run_id).await.unwrap();
    let status = timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if let ProviderEvent::TurnFinished { status, .. } = event {
                return status;
            }
        }
        panic!("turn never finished");
    })
    .await
    .unwrap();
    assert_eq!(status, TerminalRunStatus::Interrupted);
    turn.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_thread_that_asks_first_moves_an_agent_that_decides_for_itself() {
    let mut config = provider_config();
    config.env = vec![("MOCK_AUTO_MODE".to_owned(), "1".to_owned())];
    let provider = AcpProvider::new(config);
    let thread_id = ThreadId::new();
    for (access, reply) in [
        (RuntimeMode::FullAccess, "acp mock: hi [mode=auto]"),
        (RuntimeMode::ApprovalRequired, "acp mock: hi"),
        (RuntimeMode::Auto, "acp mock: hi [mode=auto]"),
        (RuntimeMode::AutoAcceptEdits, "acp mock: hi"),
    ] {
        let spec = TurnSpec {
            runtime_mode: access.clone(),
            ..TurnSpec::new("hi")
        };
        let events = run_turn_on(&provider, spec, thread_id.clone()).await;
        assert_eq!(assistant_text(&events), reply, "{access:?}");
    }
}

#[tokio::test]
async fn a_turn_that_cannot_make_the_agent_ask_does_not_run() {
    let mut config = provider_config();
    config.env = ["MOCK_AUTO_MODE", "MOCK_SET_MODE_FAILS"]
        .map(|name| (name.to_owned(), "1".to_owned()))
        .into();
    let spec = TurnSpec {
        runtime_mode: RuntimeMode::ApprovalRequired,
        ..TurnSpec::new("hi")
    };
    let thread_id = ThreadId::new();
    let (events, mut received) = mpsc::channel(64);
    let request = request(&spec, thread_id);
    let error = AcpProvider::new(config)
        .start_turn(request, events)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("ask first"), "{error}");
    assert!(
        received.try_recv().is_err(),
        "nothing was sent to the agent"
    );
}

#[tokio::test]
async fn a_refused_mode_switch_does_not_stop_a_turn_that_asks_for_nothing() {
    let mut config = provider_config();
    config.env = vec![("MOCK_SET_MODE_FAILS".to_owned(), "1".to_owned())];
    let spec = TurnSpec {
        interaction_mode: InteractionMode::Plan,
        ..TurnSpec::new("hi")
    };
    let events = run_turn(&AcpProvider::new(config), spec).await;
    assert_eq!(assistant_text(&events), "acp mock: hi");
}

#[tokio::test]
async fn opencode_holds_back_only_the_tool_that_is_about_to_ask() {
    let tool = |call: &str, name: &str| {
        serde_json::json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "$SESSION",
            "update": {"sessionUpdate": "tool_call", "toolCallId": call, "name": name,
                       "title": call, "status": "pending"}}})
    };
    let answered = serde_json::json!(
        {"jsonrpc": "2.0", "id": "$PROMPT", "result": {"stopReason": "end_turn"}});
    let script = serde_json::json!([tool("make", "bash"), tool("ask", "question"), answered]);
    for (opencode, shown) in [(true, vec!["make"]), (false, vec!["make", "ask"])] {
        let mut config = provider_config();
        if opencode {
            config.env = vec![("MOCK_OPENCODE_QUESTIONS".to_owned(), "1".to_owned())];
        }
        let prompt = format!("script:{script}");
        let events = run_turn(&AcpProvider::new(config), TurnSpec::new(&prompt)).await;
        let mut titles: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::TurnItemUpdate {
                    title: Some(title), ..
                } => Some(title.as_str()),
                _ => None,
            })
            .collect();
        titles.dedup();
        assert_eq!(titles, shown, "OpenCode: {opencode}");
    }
}
