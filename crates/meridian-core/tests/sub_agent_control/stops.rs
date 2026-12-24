use super::{DONE, LIVE, Turn};
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_core::ids::{CommandId, TurnItemId};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, EffectIntent, OrchestrationCommand,
};
use serde_json::json;

#[test]
fn a_stop_is_asked_for_once_and_shows_until_the_sub_agent_ends() {
    let mut turn = Turn::new();
    let launch = turn.call(None, LIVE);
    let decision = turn.stop(&launch).unwrap();
    assert_eq!(
        decision.effects,
        [EffectIntent::StopSubAgent {
            thread_id: turn.thread_id.clone(),
            run_id: turn.run_id.clone(),
            item_id: launch.clone(),
        }]
    );
    assert!(turn.item(&launch).stop_requested());
    assert_eq!(turn.item(&launch).status, LIVE);
    assert_eq!(turn.stop(&launch).unwrap(), CommandDecision::default());

    turn.update(&launch, LIVE);
    assert!(turn.item(&launch).stop_requested());
    assert_eq!(
        turn.item(&launch).payload.as_ref().unwrap()["agent"],
        "explorer"
    );
    turn.update(&launch, TurnItemStatus::Cancelled);
    assert!(!turn.item(&launch).stop_requested());
    assert_eq!(
        turn.stop(&launch),
        Err(CommandRejection::SubAgentNotWorking)
    );

    turn.update(&launch, LIVE);
    assert!(!turn.item(&launch).stop_requested());
    assert_eq!(turn.stop(&launch).unwrap().effects.len(), 1);
}

#[test]
fn a_provider_cannot_claim_that_the_user_asked_for_a_stop() {
    let mut turn = Turn::new();
    let launch = TurnItemId::new();
    turn.decide(OrchestrationCommand::ProviderTurnItemUpdate {
        command_id: CommandId::new(),
        thread_id: turn.thread_id.clone(),
        run_id: turn.run_id.clone(),
        item_id: launch.clone(),
        parent_item_id: None,
        kind: TurnItemKind::ToolCall,
        status: LIVE,
        title: None,
        text: None,
        payload: Some(json!({ "stopRequested": true })),
        append_text: false,
    })
    .unwrap();
    assert!(!turn.item(&launch).stop_requested());
    turn.update(&launch, LIVE);
    assert!(!turn.item(&launch).stop_requested());
}

#[test]
fn a_finished_sub_agent_can_be_stopped_while_one_below_it_works() {
    let mut turn = Turn::new();
    let outer = turn.call(None, LIVE);
    let inner = turn.call(Some(&outer), LIVE);
    let other = turn.call(None, DONE);
    turn.update(&outer, DONE);
    assert_eq!(turn.stop(&outer).unwrap().effects.len(), 1);
    assert_eq!(turn.stop(&other), Err(CommandRejection::SubAgentNotWorking));
    turn.update(&inner, DONE);
    assert_eq!(turn.stop(&inner), Err(CommandRejection::SubAgentNotWorking));
}

#[test]
fn a_stop_is_over_once_nothing_below_works_any_more() {
    let mut turn = Turn::new();
    let outer = turn.call(None, LIVE);
    let one = turn.call(Some(&outer), LIVE);
    let two = turn.call(Some(&outer), LIVE);
    turn.update(&outer, DONE);
    turn.stop(&outer).unwrap();
    turn.update(&one, TurnItemStatus::Cancelled);
    assert!(turn.item(&outer).stop_requested(), "the other one works on");
    turn.update(&two, TurnItemStatus::Cancelled);
    assert!(!turn.item(&outer).stop_requested());

    turn.update(&two, LIVE);
    assert_eq!(turn.stop(&outer).unwrap().effects.len(), 1);
}

#[test]
fn an_open_plan_alone_is_not_work() {
    let mut turn = Turn::new();
    let launch = turn.call(None, DONE);
    turn.report(&TurnItemId::new(), Some(&launch), TurnItemKind::Plan, LIVE);
    assert_eq!(
        turn.stop(&launch),
        Err(CommandRejection::SubAgentNotWorking)
    );
}

#[test]
fn a_stop_that_failed_says_so_and_can_be_asked_for_again() {
    let mut turn = Turn::new();
    let launch = turn.call(None, LIVE);
    assert_eq!(
        turn.stop_failed(&launch).unwrap(),
        CommandDecision::default()
    );
    turn.stop(&launch).unwrap();
    turn.stop_failed(&launch).unwrap();
    assert!(!turn.item(&launch).stop_requested());
    let error = turn.state.turn_items.last().unwrap();
    assert_eq!(error.kind, TurnItemKind::Error);
    assert_eq!(error.status, TurnItemStatus::Failed);
    assert_eq!(error.parent_item_id.as_ref(), Some(&launch));
    assert_eq!(error.text.as_deref(), Some("It would not."));
    assert_eq!(turn.stop(&launch).unwrap().effects.len(), 1);

    turn.update(&launch, DONE);
    let items = turn.state.turn_items.len();
    turn.stop_failed(&launch).unwrap();
    assert_eq!(turn.state.turn_items.len(), items);
}
