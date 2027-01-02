use super::support::{Agent, Recorder, outcome, text};
use meridian_core::domain::{InteractionMode, PermissionDecision, RuntimeMode};
use meridian_core::orchestration::TerminalRunStatus;

#[tokio::test]
async fn every_session_and_prompt_runs_under_meridians_approvals() {
    let agent = Agent::new();
    let handler = Recorder::deciding(PermissionDecision::Accept);
    agent.ask("hello", RuntimeMode::FullAccess, &handler).await;
    agent
        .ask("/always-approve", RuntimeMode::ApprovalRequired, &handler)
        .await;
    agent
        .ask("again", RuntimeMode::ApprovalRequired, &handler)
        .await;
    let received = agent.received();
    let opened: Vec<_> = received
        .iter()
        .filter(|m| m["method"] == "session/new")
        .collect();
    assert_eq!(opened.len(), 1);
    for key in ["yoloMode", "autoMode", "clientFsRead", "clientFsWrite"] {
        assert_eq!(opened[0]["params"]["_meta"][key], false, "{key}");
    }
    let order: Vec<_> = agent
        .methods()
        .into_iter()
        .filter(|method| {
            [
                "_x.ai/yolo_mode_changed",
                "session/set_mode",
                "session/prompt",
            ]
            .contains(&method.as_str())
        })
        .collect();
    let turn = [
        "session/set_mode",
        "_x.ai/yolo_mode_changed",
        "session/prompt",
    ];
    assert_eq!(order, turn.repeat(3));
}

#[tokio::test]
async fn plan_mode_is_set_on_every_turn() {
    let agent = Agent::new();
    let handler = Recorder::deciding(PermissionDecision::Accept);
    for mode in [
        InteractionMode::Plan,
        InteractionMode::Default,
        InteractionMode::Plan,
    ] {
        let request = agent.request("hello", RuntimeMode::FullAccess, mode, handler.clone());
        agent.run(request).await;
    }
    let modes: Vec<_> = agent
        .received()
        .iter()
        .filter(|m| m["method"] == "session/set_mode")
        .map(|m| m["params"]["modeId"].clone())
        .collect();
    assert_eq!(modes, ["plan", "default", "plan"]);
}

#[tokio::test]
async fn ask_first_prompts_and_a_declined_command_is_rejected() {
    let agent = Agent::new();
    let handler = Recorder::deciding(PermissionDecision::Decline);
    let events = agent
        .ask("command rm -rf x", RuntimeMode::ApprovalRequired, &handler)
        .await;
    assert_eq!(handler.asks(), 1);
    assert!(text(&events).contains("reject-once"), "{}", text(&events));
}

#[tokio::test]
async fn full_access_and_auto_answer_without_asking_and_without_a_grant() {
    for mode in [RuntimeMode::FullAccess, RuntimeMode::Auto] {
        let agent = Agent::new();
        let handler = Recorder::deciding(PermissionDecision::Decline);
        let events = agent.ask("command make", mode, &handler).await;
        assert_eq!(handler.asks(), 0);
        assert!(text(&events).contains("allow-once"), "{}", text(&events));
    }
}

#[tokio::test]
async fn allow_for_session_stays_in_meridian_and_covers_only_that_command() {
    let agent = Agent::new();
    let handler = Recorder::deciding(PermissionDecision::AcceptForSession);
    for (command, asks) in [("make", 1), ("make", 1), ("make clean", 2), ("make", 2)] {
        let prompt = format!("command {command}");
        let events = agent
            .ask(&prompt, RuntimeMode::ApprovalRequired, &handler)
            .await;
        assert_eq!(handler.asks(), asks, "{command}");
        assert!(text(&events).contains("allow-once"), "{}", text(&events));
        assert!(!text(&events).contains("always-allow"), "{}", text(&events));
    }
}

#[tokio::test]
async fn always_allow_is_passed_to_grok() {
    let agent = Agent::new();
    let handler = Recorder::deciding(PermissionDecision::AcceptAlways);
    let events = agent
        .ask("command make", RuntimeMode::ApprovalRequired, &handler)
        .await;
    assert!(text(&events).contains("always-allow"), "{}", text(&events));
}

#[tokio::test]
async fn accept_edits_asks_before_an_edit_outside_the_workspace() {
    let agent = Agent::new();
    let handler = Recorder::deciding(PermissionDecision::Accept);
    let inside = agent.workspace.path().join("new file é.rs");
    let prompt = format!("edit {}", inside.display());
    agent
        .ask(&prompt, RuntimeMode::AutoAcceptEdits, &handler)
        .await;
    assert_eq!(handler.asks(), 0);
    let events = agent
        .ask("edit /etc/hosts", RuntimeMode::AutoAcceptEdits, &handler)
        .await;
    assert_eq!(handler.asks(), 1);
    assert_eq!(
        outcome(&events).map(|o| o.0),
        Some(TerminalRunStatus::Completed)
    );
}

#[tokio::test]
async fn commands_in_plan_mode_ask_even_with_full_access() {
    let agent = Agent::new();
    let handler = Recorder::deciding(PermissionDecision::Decline);
    let request = agent.request(
        "command echo x",
        RuntimeMode::FullAccess,
        InteractionMode::Plan,
        handler.clone(),
    );
    agent.run(request).await;
    assert_eq!(handler.asks(), 1);
}
