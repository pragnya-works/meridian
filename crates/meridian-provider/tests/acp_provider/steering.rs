use super::{NeverAnswers, TurnSpec, assistant_text, finished, request};
use meridian_core::domain::{Message, RuntimeMode, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{MessageId, RunId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::{ProviderDriver, ProviderEvent, ProviderTurnRequest, SteerDelivery};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

fn steering_provider(native: bool) -> AcpProvider {
    AcpProvider::new(AcpProviderConfig {
        env: native
            .then(|| ("MOCK_STEERING".to_owned(), "1".to_owned()))
            .into_iter()
            .collect(),
        ..provider_config()
    })
}

pub(super) fn provider_config() -> AcpProviderConfig {
    AcpProviderConfig {
        instance_id: "acp-mock".to_owned(),
        display_name: "ACP mock".to_owned(),
        program: env!("CARGO_BIN_EXE_acp_mock_agent").to_owned(),
        args: vec![],
        env: vec![],
        mcp_servers: serde_json::json!([]),
    }
}

fn steer_message(turn: &ProviderTurnRequest, text: &str) -> Message {
    Message {
        id: MessageId::new(),
        text: text.to_owned(),
        ..turn.prompt.clone()
    }
}

async fn events_until(
    rx: &mut mpsc::Receiver<ProviderEvent>,
    done: impl Fn(&ProviderEvent) -> bool,
) -> Vec<ProviderEvent> {
    timeout(Duration::from_secs(10), async {
        let mut seen = vec![];
        while let Some(event) = rx.recv().await {
            let stop = done(&event);
            seen.push(event);
            if stop {
                return seen;
            }
        }
        panic!("turn ended early: {seen:?}");
    })
    .await
    .expect("timed out waiting for the agent")
}

fn is_delta(event: &ProviderEvent) -> bool {
    matches!(event, ProviderEvent::AssistantDelta { .. })
}

fn is_finished(event: &ProviderEvent) -> bool {
    matches!(event, ProviderEvent::TurnFinished { .. })
}

fn message_ids(events: &[ProviderEvent]) -> Vec<MessageId> {
    let mut ids = Vec::<MessageId>::new();
    for event in events {
        if let ProviderEvent::AssistantDelta { message_id, .. } = event
            && ids.last() != Some(message_id)
        {
            ids.push(message_id.clone());
        }
    }
    ids
}

#[test]
fn every_acp_agent_offers_steering() {
    for native in [false, true] {
        assert!(steering_provider(native).descriptor().capabilities.steer);
    }
}

#[tokio::test]
async fn agents_with_native_steering_take_the_message_into_the_running_turn() {
    let provider = Arc::new(steering_provider(true));
    let thread_id = ThreadId::new();
    let turn = request(&TurnSpec::new("wait"), thread_id.clone());
    let run_id = turn.run.id.clone();
    let message = steer_message(&turn, "change direction");
    let (events, mut rx) = mpsc::channel(64);
    let job = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn, events).await }
    });
    let mut seen = events_until(&mut rx, is_delta).await;

    assert_eq!(
        provider
            .steer_turn(&thread_id, &RunId::new(), &message, &[])
            .await
            .unwrap(),
        SteerDelivery::Unavailable,
        "a steer for another run must not reach this turn"
    );
    assert_eq!(
        provider
            .steer_turn(&thread_id, &run_id, &message, &[])
            .await
            .unwrap(),
        SteerDelivery::Accepted
    );
    seen.extend(events_until(&mut rx, is_finished).await);
    timeout(Duration::from_secs(10), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    assert_eq!(finished(&seen), Some(TerminalRunStatus::Completed));
    assert_eq!(assistant_text(&seen), "waitingsteered: change direction");
    assert_eq!(
        message_ids(&seen).len(),
        2,
        "the reply after the steer is its own message"
    );
    assert_eq!(
        provider
            .steer_turn(&thread_id, &run_id, &message, &[])
            .await
            .unwrap(),
        SteerDelivery::Unavailable,
        "a finished turn cannot be steered"
    );
}

#[tokio::test]
async fn native_steering_without_a_turn_to_join_leaves_the_message_queued() {
    let provider = Arc::new(steering_provider(true));
    let thread_id = ThreadId::new();
    let spec = TurnSpec {
        runtime_mode: RuntimeMode::ApprovalRequired,
        ..TurnSpec::new("needs permission")
    };
    let mut turn = request(&spec, thread_id.clone());
    turn.permission_handler = Arc::new(NeverAnswers);
    let run_id = turn.run.id.clone();
    let message = steer_message(&turn, "too early");
    let (events, mut rx) = mpsc::channel(64);
    let job = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn, events).await }
    });
    events_until(&mut rx, |event| {
        matches!(event, ProviderEvent::PermissionRequested { .. })
    })
    .await;
    assert_eq!(
        provider
            .steer_turn(&thread_id, &run_id, &message, &[])
            .await
            .unwrap(),
        SteerDelivery::Unavailable
    );
    provider.interrupt_turn(thread_id, run_id).await.unwrap();
    let seen = events_until(&mut rx, is_finished).await;
    assert_eq!(finished(&seen), Some(TerminalRunStatus::Interrupted));
    job.await.unwrap().unwrap();
}

#[tokio::test]
async fn agents_without_native_steering_continue_the_same_run_with_the_message() {
    let provider = Arc::new(steering_provider(false));
    let thread_id = ThreadId::new();
    let turn = request(&TurnSpec::new("wait with tool"), thread_id.clone());
    let run_id = turn.run.id.clone();
    let message = steer_message(&turn, "change direction");
    let (events, mut rx) = mpsc::channel(256);
    let job = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn, events).await }
    });
    let mut seen = events_until(&mut rx, is_delta).await;
    assert_eq!(
        timeout(
            Duration::from_secs(10),
            provider.steer_turn(&thread_id, &run_id, &message, &[])
        )
        .await
        .unwrap()
        .unwrap(),
        SteerDelivery::Accepted
    );
    seen.extend(events_until(&mut rx, is_finished).await);
    timeout(Duration::from_secs(10), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    assert_eq!(finished(&seen), Some(TerminalRunStatus::Completed));
    assert_eq!(
        seen.iter()
            .filter(|event| matches!(event, ProviderEvent::TurnStarted { .. }))
            .count(),
        1
    );
    assert_eq!(assistant_text(&seen), "waitingacp mock: change direction");
    assert_eq!(message_ids(&seen).len(), 2);
    let tools = seen
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::TurnItemUpdate {
                kind: TurnItemKind::ToolCall,
                item_id,
                status,
                ..
            } => Some((item_id.clone(), status.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    let stopped = &tools[0].0;
    assert_eq!(
        tools.iter().rfind(|(id, _)| id == stopped).unwrap().1,
        TurnItemStatus::Cancelled
    );
    let resumed = tools.iter().find(|(id, _)| id != stopped).unwrap();
    assert_eq!(
        tools.iter().rfind(|(id, _)| *id == resumed.0).unwrap().1,
        TurnItemStatus::Completed
    );
}

#[tokio::test]
async fn steering_never_cancels_a_question_the_user_is_answering() {
    let provider = Arc::new(steering_provider(false));
    let thread_id = ThreadId::new();
    let spec = TurnSpec {
        runtime_mode: RuntimeMode::ApprovalRequired,
        ..TurnSpec::new("needs permission")
    };
    let mut turn = request(&spec, thread_id.clone());
    turn.permission_handler = Arc::new(NeverAnswers);
    let run_id = turn.run.id.clone();
    let message = steer_message(&turn, "while approving");
    let (events, mut rx) = mpsc::channel(64);
    let job = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn, events).await }
    });
    events_until(&mut rx, |event| {
        matches!(event, ProviderEvent::PermissionRequested { .. })
    })
    .await;
    assert_eq!(
        provider
            .steer_turn(&thread_id, &run_id, &message, &[])
            .await
            .unwrap(),
        SteerDelivery::Unavailable
    );
    provider.interrupt_turn(thread_id, run_id).await.unwrap();
    let seen = events_until(&mut rx, is_finished).await;
    assert_eq!(finished(&seen), Some(TerminalRunStatus::Interrupted));
    job.await.unwrap().unwrap();
}
