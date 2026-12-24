use super::{DONE, LIVE, Turn};
use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::handoff::{MessageFiles, conversation};
use meridian_core::ids::{CommandId, TurnItemId};
use meridian_core::orchestration::SubAgentMessageOutcome::{Delivered, Refused, Unconfirmed};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, EffectIntent, OrchestrationCommand, TerminalRunStatus,
};
use serde_json::json;

#[test]
fn a_message_is_recorded_below_its_sub_agent_and_settles() {
    for (outcome, status, reason) in [
        (Delivered, DONE, None),
        (
            Refused("Late.".into()),
            TurnItemStatus::Failed,
            Some("Late."),
        ),
        (
            Unconfirmed("No answer.".into()),
            TurnItemStatus::Cancelled,
            Some("No answer."),
        ),
    ] {
        let mut turn = Turn::new();
        let launch = turn.call(None, LIVE);
        let note = TurnItemId::new();
        let decision = turn
            .message(&launch, &note, " look at the lexer \n")
            .unwrap();
        assert_eq!(
            decision.effects,
            [EffectIntent::MessageSubAgent {
                thread_id: turn.thread_id.clone(),
                run_id: turn.run_id.clone(),
                item_id: launch.clone(),
                message_id: note.clone(),
            }]
        );
        let item = turn.item(&note);
        assert!(item.is_sub_agent_message());
        assert_eq!(item.status, LIVE);
        assert_eq!(item.parent_item_id.as_ref(), Some(&launch));
        assert_eq!(item.text.as_deref(), Some(" look at the lexer \n"));
        assert_eq!(turn.state.messages.len(), 1);

        turn.settle(&note, outcome).unwrap();
        assert_eq!(turn.item(&note).status, status);
        let shown = turn.item(&note).payload.as_ref();
        assert_eq!(
            shown.map(|payload| payload["error"].as_str().unwrap()),
            reason
        );
    }
}

#[test]
fn a_message_sent_again_is_one_message() {
    let mut turn = Turn::new();
    let launch = turn.call(None, LIVE);
    let note = TurnItemId::new();
    turn.message(&launch, &note, "hello").unwrap();
    let before = turn.state.clone();
    assert_eq!(
        turn.message(&launch, &note, "hello").unwrap(),
        CommandDecision::default()
    );
    turn.settle(&note, Delivered).unwrap();
    turn.update(&launch, DONE);
    assert_eq!(
        turn.message(&launch, &note, "hello").unwrap(),
        CommandDecision::default()
    );
    assert_eq!(turn.state.turn_items.len(), before.turn_items.len());
}

#[test]
fn an_id_that_is_taken_is_no_retry() {
    let mut turn = Turn::new();
    let (launch, other) = (turn.call(None, LIVE), turn.call(None, LIVE));
    let note = TurnItemId::new();
    turn.message(&launch, &note, "hello").unwrap();
    let before = turn.state.clone();
    for (to, id, text) in [
        (&launch, &note, "hello there"),
        (&other, &note, "hello"),
        (&launch, &other, "hello"),
    ] {
        let refused = turn.message(to, id, text);
        assert_eq!(refused, Err(CommandRejection::MessageIdTaken));
    }
    assert_eq!(turn.state, before);
}

#[test]
fn a_message_needs_text_and_a_sub_agent_that_works_on() {
    let mut turn = Turn::new();
    let launch = turn.call(None, LIVE);
    for text in ["", " \n\t"] {
        assert_eq!(
            turn.message(&launch, &TurnItemId::new(), text),
            Err(CommandRejection::EmptyMessage)
        );
    }
    turn.stop(&launch).unwrap();
    assert_eq!(
        turn.message(&launch, &TurnItemId::new(), "hi"),
        Err(CommandRejection::SubAgentNotWorking)
    );
    turn.update(&launch, DONE);
    assert_eq!(
        turn.message(&launch, &TurnItemId::new(), "hi"),
        Err(CommandRejection::SubAgentNotWorking)
    );
}

#[test]
fn a_sub_agent_that_waits_to_start_takes_a_message_if_it_says_so() {
    let mut turn = Turn::new();
    let waiting = TurnItemId::new();
    let says = |turn: &mut Turn, messageable: bool| {
        turn.decide(OrchestrationCommand::ProviderTurnItemUpdate {
            command_id: CommandId::new(),
            thread_id: turn.thread_id.clone(),
            run_id: turn.run_id.clone(),
            item_id: waiting.clone(),
            parent_item_id: None,
            kind: TurnItemKind::ToolCall,
            status: TurnItemStatus::Pending,
            title: Some("Explore".into()),
            text: None,
            payload: Some(json!({"launchesAgent": true, "messageable": messageable})),
            append_text: false,
        })
        .unwrap();
    };
    says(&mut turn, false);
    assert!(!turn.item(&waiting).is_queued());
    assert_eq!(
        turn.message(&waiting, &TurnItemId::new(), "hi"),
        Err(CommandRejection::SubAgentNotWorking)
    );
    says(&mut turn, true);
    assert!(turn.item(&waiting).is_queued());
    let id = TurnItemId::new();
    turn.message(&waiting, &id, "hi").unwrap();
    assert_eq!(turn.item(&id).parent_item_id.as_ref(), Some(&waiting));
    turn.stop(&waiting).unwrap();
    assert_eq!(
        turn.message(&waiting, &TurnItemId::new(), "hi"),
        Err(CommandRejection::SubAgentNotWorking)
    );
}

#[test]
fn a_turn_that_ends_leaves_no_message_on_its_way() {
    for status in [
        TerminalRunStatus::Completed,
        TerminalRunStatus::Failed,
        TerminalRunStatus::Interrupted,
    ] {
        let mut turn = Turn::new();
        let launch = turn.call(None, LIVE);
        let (sent, unsent) = (TurnItemId::new(), TurnItemId::new());
        turn.message(&launch, &sent, "first").unwrap();
        turn.message(&launch, &unsent, "second").unwrap();
        turn.stop(&launch).unwrap();
        turn.finish(status);
        assert_eq!(turn.item(&unsent).status, TurnItemStatus::Cancelled);
        assert!(!turn.item(&launch).stop_requested());
        turn.settle(&sent, Delivered).unwrap();
        assert_eq!(turn.item(&sent).status, DONE);
    }
}

#[test]
fn only_a_message_to_a_sub_agent_settles_as_one() {
    let mut turn = Turn::new();
    let launch = turn.call(None, LIVE);
    let own = turn.state.turn_items.iter();
    let own = own
        .clone()
        .find(|item| item.kind == TurnItemKind::UserMessage)
        .unwrap()
        .id
        .clone();
    for item in [&own, &launch, &TurnItemId::new()] {
        assert_eq!(
            turn.settle(item, Delivered),
            Err(CommandRejection::SubAgentMissing)
        );
    }
}

#[test]
fn the_conversation_never_mistakes_a_sub_agents_message_for_its_own() {
    let mut turn = Turn::new();
    let launch = turn.call(None, LIVE);
    let (sent, lost) = (TurnItemId::new(), TurnItemId::new());
    turn.message(&launch, &sent, "check the lexer").unwrap();
    turn.settle(&sent, Delivered).unwrap();
    turn.message(&launch, &lost, "check the parser").unwrap();
    turn.settle(&lost, Refused("Too late.".into())).unwrap();
    turn.update(&launch, DONE);

    let order = |turn: &Turn| {
        let position = |id: &TurnItemId| {
            let mut items = turn.state.turn_items.iter();
            items.position(|item| item.id == *id).unwrap()
        };
        (position(&launch), position(&sent), position(&lost))
    };
    let before = order(&turn);
    turn.send("next");
    assert_eq!(order(&turn), before);

    turn.finish(TerminalRunStatus::Completed);
    let next = turn.state.runs.last().unwrap().id.clone();
    let history = conversation(&turn.state, &next, "agent", "/work", &MessageFiles::new());
    let history = history.history.unwrap();
    assert!(history.contains("User to a sub-agent: check the lexer"));
    assert!(!history.contains("User: check the lexer"));
    assert!(!history.contains("check the parser"));
}

#[test]
fn a_message_on_its_way_is_no_work_of_the_sub_agent() {
    let mut turn = Turn::new();
    let launch = turn.call(None, LIVE);
    let id = TurnItemId::new();
    turn.message(&launch, &id, "check the lexer").unwrap();
    turn.update(&launch, DONE);
    assert_eq!(turn.item(&id).status, LIVE);
    assert_eq!(
        turn.stop(&launch),
        Err(CommandRejection::SubAgentNotWorking)
    );
    turn.call(Some(&launch), LIVE);
    turn.stop(&launch).unwrap();
}

#[test]
fn commands_and_effects_read_back_as_written() {
    let mut turn = Turn::new();
    let launch = turn.call(None, LIVE);
    let mut effects = turn
        .message(&launch, &TurnItemId::new(), "hi")
        .unwrap()
        .effects;
    effects.extend(turn.stop(&launch).unwrap().effects);
    for effect in effects {
        let json = serde_json::to_string(&effect).unwrap();
        assert_eq!(serde_json::from_str::<EffectIntent>(&json).unwrap(), effect);
    }
    let item = serde_json::to_value(turn.item(&launch)).unwrap();
    assert!(
        serde_json::from_value::<TurnItem>(item)
            .unwrap()
            .stop_requested()
    );
}
