use super::support::{Agent, DEADLINE, Recorder, outcome, text, until};
use meridian_core::domain::{InteractionMode, PermissionDecision, RuntimeMode, TurnItemKind};
use meridian_core::ids::TurnItemId;
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{ProviderDriver, ProviderEvent, SteerDelivery, SubAgentMessage};
use tokio::sync::mpsc;
use tokio::time::timeout;

fn running_child(title: &'static str) -> impl FnMut(&ProviderEvent) -> Option<TurnItemId> {
    move |event| match event {
        ProviderEvent::TurnItemUpdate {
            item_id,
            payload: Some(payload),
            ..
        } if payload["title"] == title && payload["stoppable"] == true => Some(item_id.clone()),
        _ => None,
    }
}

#[tokio::test]
async fn a_background_sub_agent_keeps_the_turn_open_and_asks_under_itself() {
    let agent = Agent::new();
    let handler = Recorder::deciding(PermissionDecision::Accept);
    let events = agent
        .ask("background a", RuntimeMode::ApprovalRequired, &handler)
        .await;
    assert_eq!(handler.asks(), 1);
    let launch = events
        .iter()
        .find_map(running_child("a"))
        .expect("the sub-agent");
    let asked_under = events.iter().find_map(|event| match event {
        ProviderEvent::PermissionRequested { parent_item_id, .. } => Some(parent_item_id.clone()),
        _ => None,
    });
    assert_eq!(asked_under, Some(Some(launch)));
    assert!(text(&events).contains("follow-up"), "{}", text(&events));
    assert_eq!(
        outcome(&events).map(|o| o.0),
        Some(TerminalRunStatus::Completed)
    );
}

#[tokio::test]
async fn two_sub_agents_finishing_together_share_one_follow_up() {
    let agent = Agent::new();
    let handler = Recorder::deciding(PermissionDecision::Accept);
    let events = agent
        .ask("background a b", RuntimeMode::FullAccess, &handler)
        .await;
    assert_eq!(
        text(&events).matches("follow-up").count(),
        1,
        "{}",
        text(&events)
    );
    assert_eq!(
        outcome(&events).map(|o| o.0),
        Some(TerminalRunStatus::Completed)
    );
}

#[tokio::test]
async fn one_sub_agent_takes_a_message_while_another_is_stopped() {
    let agent = Agent::new();
    let handler = Recorder::deciding(PermissionDecision::Accept);
    let request = agent.request(
        "waiting a b",
        RuntimeMode::FullAccess,
        InteractionMode::Default,
        handler,
    );
    let run = request.run.id.clone();
    let provider = agent.provider.clone();
    let (events, mut received) = mpsc::channel(1024);
    let turn = tokio::spawn(async move { provider.start_turn(request, events).await });
    let mut seen = Vec::new();
    let a = until(&mut received, &mut seen, running_child("a")).await;
    let b = until(&mut received, &mut seen, running_child("b")).await;
    let stopped = agent.provider.stop_sub_agent(&agent.thread, &run, &a).await;
    assert_eq!(stopped.expect("stop"), SteerDelivery::Accepted);
    let id = TurnItemId::new();
    let message = SubAgentMessage {
        id: &id,
        text: "hi",
    };
    let sent = agent
        .provider
        .message_sub_agent(&agent.thread, &run, &b, message)
        .await;
    assert_eq!(sent.expect("message"), SteerDelivery::Accepted);
    until(&mut received, &mut seen, |event| match event {
        ProviderEvent::TurnItemUpdate {
            kind: TurnItemKind::AssistantMessage,
            text: Some(text),
            ..
        } if text == "got: hi" => Some(()),
        _ => None,
    })
    .await;
    let stopped = agent.provider.stop_sub_agent(&agent.thread, &run, &b).await;
    assert_eq!(stopped.expect("stop"), SteerDelivery::Accepted);
    timeout(DEADLINE, turn)
        .await
        .expect("turn timed out")
        .expect("turn task")
        .expect("turn failed");
    let cancelled: Vec<_> = agent
        .received()
        .iter()
        .filter(|m| m["method"] == "_x.ai/subagent/cancel")
        .map(|m| m["params"]["subagentId"].clone())
        .collect();
    assert_eq!(cancelled, ["id-a", "id-b"]);
}

#[tokio::test]
async fn stopping_the_turn_stops_every_sub_agent() {
    let agent = Agent::new();
    let handler = Recorder::deciding(PermissionDecision::Accept);
    let request = agent.request(
        "waiting a b c",
        RuntimeMode::FullAccess,
        InteractionMode::Default,
        handler,
    );
    let run = request.run.id.clone();
    let provider = agent.provider.clone();
    let (events, mut received) = mpsc::channel(1024);
    let turn = tokio::spawn(async move { provider.start_turn(request, events).await });
    let mut seen = Vec::new();
    until(&mut received, &mut seen, running_child("c")).await;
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
    let cancelled = agent
        .methods()
        .iter()
        .filter(|method| *method == "_x.ai/subagent/cancel")
        .count();
    assert_eq!(cancelled, 3);
}
