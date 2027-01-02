use super::support::{Agent, DEADLINE, Recorder, outcome, text, until};
use meridian_core::domain::{InteractionMode, PermissionDecision, RuntimeMode, TurnItemKind};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::acp::AcpProvider;
use meridian_provider::{ProviderDriver, ProviderEvent};
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

fn handler() -> std::sync::Arc<Recorder> {
    Recorder::deciding(PermissionDecision::Accept)
}

async fn start_error(agent: &Agent, provider: &AcpProvider, wait: Duration) -> String {
    let request = agent.request(
        "hello",
        RuntimeMode::FullAccess,
        InteractionMode::Default,
        handler(),
    );
    let (events, _received) = mpsc::channel(1024);
    timeout(wait, provider.start_turn(request, events))
        .await
        .expect("no error in time")
        .expect_err("the turn should fail")
        .to_string()
}

#[tokio::test]
async fn a_reply_that_arrives_between_turns_is_shown_first_in_the_next() {
    let agent = Agent::new();
    agent.ask("late", RuntimeMode::FullAccess, &handler()).await;
    let events = agent
        .ask("hello", RuntimeMode::FullAccess, &handler())
        .await;
    let reply = text(&events);
    assert!(
        reply.starts_with("the background command finished. "),
        "{reply}"
    );
    assert!(reply.ends_with("echo: hello"), "{reply}");
}

#[tokio::test]
async fn retries_are_shown_and_stop_ends_them() {
    let agent = Agent::new();
    let request = agent.request(
        "retry",
        RuntimeMode::FullAccess,
        InteractionMode::Default,
        handler(),
    );
    let run = request.run.id.clone();
    let provider = agent.provider.clone();
    let (events, mut received) = mpsc::channel(1024);
    let turn = tokio::spawn(async move { provider.start_turn(request, events).await });
    let mut seen = Vec::new();
    let note = until(&mut received, &mut seen, |event| match event {
        ProviderEvent::TurnItemUpdate {
            kind: TurnItemKind::Notification,
            title: Some(title),
            ..
        } => Some(title.clone()),
        _ => None,
    })
    .await;
    assert!(
        note.contains("retrying (1 of 50): API error (status 500)"),
        "{note}"
    );
    agent
        .provider
        .interrupt_turn(agent.thread.clone(), run)
        .await
        .expect("interrupt");
    timeout(DEADLINE, turn)
        .await
        .expect("turn timed out")
        .expect("turn task")
        .expect("turn failed");
    while let Ok(event) = received.try_recv() {
        seen.push(event);
    }
    assert_eq!(
        outcome(&seen).map(|o| o.0),
        Some(TerminalRunStatus::Interrupted)
    );
}

#[tokio::test]
async fn a_failed_turn_says_why() {
    let agent = Agent::new();
    let events = agent.ask("fail", RuntimeMode::FullAccess, &handler()).await;
    let (status, error) = outcome(&events).expect("finished");
    assert_eq!(status, TerminalRunStatus::Failed);
    let error = error.expect("an error");
    assert!(error.contains("Incorrect API key"), "{error}");
}

#[tokio::test]
async fn a_crash_fails_the_turn_and_the_next_one_starts_again() {
    let agent = Agent::new();
    let request = agent.request(
        "crash",
        RuntimeMode::FullAccess,
        InteractionMode::Default,
        handler(),
    );
    let (events, _received) = mpsc::channel(1024);
    let failed = timeout(DEADLINE, agent.provider.start_turn(request, events))
        .await
        .expect("turn timed out");
    assert!(failed.is_err());
    let events = agent
        .ask("hello", RuntimeMode::FullAccess, &handler())
        .await;
    assert!(text(&events).contains("echo: hello"));
}

#[tokio::test]
async fn closing_a_thread_closes_the_grok_session() {
    let agent = Agent::new();
    agent
        .ask("hello", RuntimeMode::FullAccess, &handler())
        .await;
    agent
        .provider
        .close_thread(agent.thread.clone())
        .await
        .expect("close");
    assert!(
        agent
            .methods()
            .iter()
            .any(|method| method == "session/close")
    );
}

#[tokio::test]
async fn a_resumed_session_is_loaded_with_approvals_on() {
    let agent = Agent::new();
    let mut request = agent.request(
        "hello",
        RuntimeMode::ApprovalRequired,
        InteractionMode::Default,
        handler(),
    );
    request.conversation.session_id = Some("grok-mock-session".to_owned());
    let events = agent.run(request).await;
    assert_eq!(
        outcome(&events).map(|o| o.0),
        Some(TerminalRunStatus::Completed)
    );
    let loaded: Vec<_> = agent
        .received()
        .into_iter()
        .filter(|m| m["method"] == "session/load")
        .collect();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0]["params"]["_meta"]["yoloMode"], false);
}

#[tokio::test]
async fn the_preset_refuses_a_program_that_is_not_grok_build() {
    let agent = Agent::new();
    let directory = tempfile::tempdir().expect("tempdir");
    let program = directory.path().join("grok");
    std::fs::copy(env!("CARGO_BIN_EXE_grok_mock_agent"), &program).expect("copy");
    let provider = Agent::provider(
        program.display().to_string(),
        &["agent", "--no-leader", "stdio"],
        vec![("MOCK_NOT_GROK".to_owned(), "1".to_owned())],
    );
    let error = start_error(&agent, &provider, DEADLINE).await;
    assert!(error.contains("is not Grok Build"), "{error}");
    assert!(error.contains(&program.display().to_string()), "{error}");
}

#[tokio::test]
async fn an_agent_silent_at_initialize_fails_within_the_limit() {
    let agent = Agent::with_env(&[("MOCK_SILENT", "initialize")]);
    let error = start_error(&agent, &agent.provider, Duration::from_secs(65)).await;
    assert!(error.contains("no answer in 60 seconds"), "{error}");
}

#[tokio::test]
async fn an_agent_silent_at_session_new_fails_within_the_limit() {
    let agent = Agent::with_env(&[("MOCK_SILENT", "session/new")]);
    let error = start_error(&agent, &agent.provider, Duration::from_secs(125)).await;
    assert!(error.contains("no answer in 120 seconds"), "{error}");
}
