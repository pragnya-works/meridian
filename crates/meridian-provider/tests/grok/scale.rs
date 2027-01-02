use super::support::{Agent, DEADLINE, Recorder, outcome, text, until};
use meridian_core::domain::{InteractionMode, PermissionDecision, RuntimeMode, TurnItemKind};
use meridian_core::ids::ThreadId;
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{ProviderDriver, ProviderError, ProviderEvent, ProviderTurnRequest};
use tokio::sync::mpsc;
use tokio::time::timeout;

async fn drained(
    agent: &Agent,
    request: ProviderTurnRequest,
) -> (Result<(), ProviderError>, Vec<ProviderEvent>) {
    let (events, mut received) = mpsc::channel(64);
    let collect = tokio::spawn(async move {
        let mut seen = Vec::new();
        while let Some(event) = received.recv().await {
            seen.push(event);
        }
        seen
    });
    let result = timeout(DEADLINE, agent.provider.start_turn(request, events))
        .await
        .expect("turn timed out");
    (result, collect.await.expect("collector"))
}

fn request(agent: &Agent, prompt: &str) -> ProviderTurnRequest {
    agent.request(
        prompt,
        RuntimeMode::FullAccess,
        InteractionMode::Default,
        Recorder::deciding(PermissionDecision::Accept),
    )
}

#[tokio::test]
async fn thirty_threads_at_once_each_get_their_own_reply() {
    let agent = std::sync::Arc::new(Agent::new());
    let mut turns = tokio::task::JoinSet::new();
    for index in 0..30 {
        let agent = agent.clone();
        turns.spawn(async move {
            let mut request = request(&agent, &format!("hello {index}"));
            let thread = ThreadId::new();
            request.thread.id = thread.clone();
            request.run.thread_id = thread.clone();
            request.prompt.thread_id = thread;
            let events = agent.run(request).await;
            assert!(text(&events).ends_with(&format!("echo: hello {index}")));
        });
    }
    while let Some(finished) = turns.join_next().await {
        finished.expect("every thread finishes");
    }
}

#[tokio::test]
async fn reopening_a_thread_many_times_leaves_no_process_behind() {
    let agent = Agent::new();
    for _ in 0..25 {
        let (result, _) = drained(&agent, request(&agent, "hello")).await;
        result.expect("turn");
        agent
            .provider
            .close_thread(agent.thread.clone())
            .await
            .expect("close");
    }
    let pids: Vec<u64> = agent
        .received()
        .iter()
        .filter_map(|message| message["pid"].as_u64())
        .collect();
    assert_eq!(pids.len(), 25);
    for pid in pids {
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .expect("kill -0")
            .status
            .success();
        assert!(!alive, "process {pid} is still running");
    }
}

#[tokio::test]
async fn twenty_thousand_updates_arrive_complete_and_in_order() {
    let agent = Agent::new();
    let (result, events) = drained(&agent, request(&agent, "flood 20000")).await;
    result.expect("turn");
    let expected: String = (0..20_000).map(|index| format!("{index};")).collect();
    assert_eq!(text(&events), expected);
}

#[tokio::test]
async fn a_five_megabyte_reply_is_kept_whole() {
    let agent = Agent::new();
    let (result, events) = drained(&agent, request(&agent, "big 5242880")).await;
    result.expect("turn");
    assert_eq!(text(&events).len(), 5_242_880);
}

#[tokio::test]
async fn a_message_past_the_transport_limit_fails_clearly_and_recovers() {
    let agent = Agent::new();
    let (result, _) = drained(&agent, request(&agent, "big 17825792")).await;
    let error = result.expect_err("too big").to_string();
    assert!(error.contains("exceeded"), "{error}");
    let (result, events) = drained(&agent, request(&agent, "hello")).await;
    result.expect("turn");
    assert!(text(&events).ends_with("echo: hello"));
}

#[tokio::test]
async fn questions_past_the_open_limit_are_skipped_visibly_and_stop_closes_the_rest() {
    let agent = Agent::new();
    let request = request(&agent, "questions 20");
    let run = request.run.id.clone();
    let provider = agent.provider.clone();
    let (events, mut received) = mpsc::channel(1024);
    let turn = tokio::spawn(async move { provider.start_turn(request, events).await });
    let mut seen = Vec::new();
    let mut skipped = 0;
    until(&mut received, &mut seen, |event| {
        if matches!(
            event,
            ProviderEvent::TurnItemUpdate {
                kind: TurnItemKind::Error,
                ..
            }
        ) {
            skipped += 1;
        }
        (skipped == 4).then_some(())
    })
    .await;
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
    let opened = seen
        .iter()
        .filter(|event| matches!(event, ProviderEvent::PermissionRequested { .. }))
        .count();
    let closed = seen
        .iter()
        .filter(|event| matches!(event, ProviderEvent::UserInputClosed { .. }))
        .count();
    assert_eq!((opened, closed), (16, 16));
    assert_eq!(
        outcome(&seen).map(|o| o.0),
        Some(TerminalRunStatus::Interrupted)
    );
}
