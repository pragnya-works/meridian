use super::support::{Agent, Recorder, answers, outcome, text};
use meridian_core::domain::{InteractionMode, ProviderRequestKind, RuntimeMode, TurnItemKind};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::ProviderEvent;
use serde_json::Value;

fn form(events: &[ProviderEvent]) -> Value {
    events
        .iter()
        .find_map(|event| match event {
            ProviderEvent::PermissionRequested {
                kind: ProviderRequestKind::UserInput,
                payload,
                ..
            } => payload.clone(),
            _ => None,
        })
        .expect("a question card")
}

#[tokio::test]
async fn grok_receives_the_picked_and_typed_answers_once_per_question() {
    let agent = Agent::new();
    let handler = Recorder::answering(Some(answers(&[
        ("question_0", &[1], None),
        ("question_1", &[0, 1], Some("and XL")),
    ])));
    let events = agent
        .ask("question", RuntimeMode::FullAccess, &handler)
        .await;
    assert_eq!(form(&events)["questions"].as_array().map(Vec::len), Some(2));
    let reply = text(&events);
    for expected in [
        r#""outcome":"accepted""#,
        r#""Pick a color?":["Blue"]"#,
        r#""Pick sizes?":["S","L"]"#,
        r#""Pick sizes?":{"notes":"and XL"}"#,
    ] {
        assert!(reply.contains(expected), "{expected} in {reply}");
    }
}

#[tokio::test]
async fn a_typed_answer_is_sent_as_other_and_a_skip_cancels() {
    let agent = Agent::new();
    let typed = Recorder::answering(Some(answers(&[("question_0", &[], Some("teal"))])));
    let reply = text(&agent.ask("question", RuntimeMode::FullAccess, &typed).await);
    assert!(reply.contains(r#""Pick a color?":["Other"]"#), "{reply}");
    assert!(reply.contains(r#""notes":"teal""#), "{reply}");
    let skipped = Recorder::answering(None);
    let reply = text(
        &agent
            .ask("question", RuntimeMode::FullAccess, &skipped)
            .await,
    );
    assert!(reply.contains(r#"{"outcome":"cancelled"}"#), "{reply}");
}

#[tokio::test]
async fn the_plan_is_shown_and_approval_or_feedback_reaches_grok() {
    for (answer, expected) in [
        (
            answers(&[("plan", &[0], None)]),
            r#"{"outcome":"approved"}"#,
        ),
        (
            answers(&[("plan", &[1], Some("add tests"))]),
            r#""feedback":"add tests""#,
        ),
    ] {
        let agent = Agent::new();
        let handler = Recorder::answering(Some(answer));
        let request = agent.request(
            "plan",
            RuntimeMode::FullAccess,
            InteractionMode::Plan,
            handler.clone(),
        );
        let events = agent.run(request).await;
        assert!(events.iter().any(|event| matches!(
            event,
            ProviderEvent::TurnItemUpdate { kind: TurnItemKind::ProposedPlan, text: Some(plan), .. }
                if plan == "# The plan"
        )));
        assert!(text(&events).contains(expected), "{}", text(&events));
        assert_eq!(
            outcome(&events).map(|o| o.0),
            Some(TerminalRunStatus::Completed)
        );
    }
}

#[tokio::test]
async fn an_update_without_a_prompt_id_does_not_split_the_reply() {
    let agent = Agent::new();
    let events = agent
        .ask("split", RuntimeMode::FullAccess, &Recorder::answering(None))
        .await;
    let messages: std::collections::HashSet<_> = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::AssistantDelta { message_id, .. } => Some(message_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(text(&events), "one reply");
    assert_eq!(messages.len(), 1);
}

#[tokio::test]
async fn the_context_meter_follows_grok() {
    let agent = Agent::new();
    let handler = Recorder::answering(None);
    let events = agent.ask("hello", RuntimeMode::FullAccess, &handler).await;
    let usage: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::ContextUsage { usage, .. } => Some(*usage),
            _ => None,
        })
        .collect();
    assert_eq!(usage.len(), 1, "{usage:?}");
    assert_eq!(
        (usage[0].used_tokens, usage[0].window_tokens),
        (4321, Some(500_000))
    );
}
