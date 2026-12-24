//! Stopping one sub-agent and writing to it while its turn runs.

use SubAgentMessageOutcome::{Delivered, Refused, Unconfirmed};
use chrono::{DateTime, Duration, TimeZone, Utc};
use meridian_core::domain::{
    InteractionMode, ModelSelection, RuntimeMode, ThreadState, TurnItem, TurnItemKind,
    TurnItemStatus,
};
use meridian_core::handoff::{MessageFiles, conversation};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, EffectIntent, OrchestrationCommand, Orchestrator,
    SubAgentMessageOutcome, TerminalRunStatus,
};
use serde_json::json;

type Decided = Result<CommandDecision, CommandRejection>;

/// A thread whose agent is at work, driven one command per second.
struct Turn {
    state: ThreadState,
    thread_id: ThreadId,
    run_id: RunId,
    now: DateTime<Utc>,
}

impl Turn {
    fn new() -> Self {
        let mut turn = Self {
            state: ThreadState::default(),
            thread_id: ThreadId::new(),
            run_id: RunId::new(),
            now: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        };
        turn.decide(OrchestrationCommand::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: turn.thread_id.clone(),
            project_id: ProjectId::new(),
            title: "Thread".into(),
            model_selection: ModelSelection {
                provider_instance_id: "agent".into(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: None,
        })
        .unwrap();
        turn.begin("go");
        turn
    }

    fn decide(&mut self, command: OrchestrationCommand) -> Decided {
        self.now += Duration::seconds(1);
        let decision = Orchestrator::decide(&self.state, &command, self.now)?;
        for event in &decision.events {
            self.state.apply(event);
        }
        Ok(decision)
    }

    fn send(&mut self, text: &str) -> RunId {
        self.decide(OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            message_id: MessageId::new(),
            text: text.into(),
            attachments: vec![],
            output_schema: None,
        })
        .unwrap();
        self.state.runs.last().unwrap().id.clone()
    }

    fn begin(&mut self, text: &str) {
        self.run_id = self.send(text);
        self.decide(OrchestrationCommand::ProviderTurnStarted {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
        })
        .unwrap();
    }

    fn report(
        &mut self,
        id: &TurnItemId,
        parent: Option<&TurnItemId>,
        kind: TurnItemKind,
        status: TurnItemStatus,
    ) {
        self.decide(OrchestrationCommand::ProviderTurnItemUpdate {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            item_id: id.clone(),
            parent_item_id: parent.cloned(),
            kind,
            status,
            title: Some("Explore".into()),
            text: None,
            // What a provider says of a call replaces what it said before.
            payload: Some(json!({ "agent": "explorer" })),
            append_text: false,
        })
        .unwrap();
    }

    fn call(&mut self, parent: Option<&TurnItemId>, status: TurnItemStatus) -> TurnItemId {
        let id = TurnItemId::new();
        self.report(&id, parent, TurnItemKind::ToolCall, status);
        id
    }

    fn update(&mut self, id: &TurnItemId, status: TurnItemStatus) {
        self.report(id, None, TurnItemKind::ToolCall, status);
    }

    fn stop(&mut self, item: &TurnItemId) -> Decided {
        self.decide(OrchestrationCommand::SubAgentStop {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            item_id: item.clone(),
        })
    }

    fn stop_failed(&mut self, item: &TurnItemId) -> Decided {
        self.decide(OrchestrationCommand::SubAgentStopFailed {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            item_id: item.clone(),
            error: "It would not.".into(),
        })
    }

    fn message(&mut self, item: &TurnItemId, id: &TurnItemId, text: &str) -> Decided {
        self.decide(OrchestrationCommand::SubAgentMessage {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            item_id: item.clone(),
            message_id: id.clone(),
            text: text.into(),
        })
    }

    fn settle(&mut self, message: &TurnItemId, outcome: SubAgentMessageOutcome) -> Decided {
        self.decide(OrchestrationCommand::SubAgentMessageSettled {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            item_id: message.clone(),
            outcome,
        })
    }

    fn finish(&mut self, status: TerminalRunStatus) {
        self.decide(OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            status,
            error: None,
        })
        .unwrap();
    }

    fn item(&self, id: &TurnItemId) -> &TurnItem {
        let mut items = self.state.turn_items.iter();
        items.find(|item| item.id == *id).unwrap()
    }
}

const LIVE: TurnItemStatus = TurnItemStatus::Streaming;
const DONE: TurnItemStatus = TurnItemStatus::Completed;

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

    // What the provider still reports of it does not undo the request.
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

    // Put to work again, it is a sub-agent like any other.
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
    // Nor does word that it goes on working amount to one.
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

    // Its agent puts one to work again, which can be stopped like before.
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
    // One nobody asked for has nothing to report.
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

    // It ended by itself meanwhile, so there is nothing left to complain of.
    turn.update(&launch, DONE);
    let items = turn.state.turn_items.len();
    turn.stop_failed(&launch).unwrap();
    assert_eq!(turn.state.turn_items.len(), items);
}

#[test]
fn only_a_tool_call_of_a_running_turn_can_be_stopped_or_messaged() {
    let mut turn = Turn::new();
    let launch = turn.call(None, LIVE);
    let thought = TurnItemId::new();
    turn.report(&thought, None, TurnItemKind::Reasoning, LIVE);
    let note = TurnItemId::new();
    for item in [&TurnItemId::new(), &thought] {
        assert_eq!(turn.stop(item), Err(CommandRejection::SubAgentMissing));
        assert_eq!(
            turn.message(item, &note, "hi"),
            Err(CommandRejection::SubAgentMissing)
        );
    }
    turn.decide(OrchestrationCommand::RunInterrupt {
        command_id: CommandId::new(),
        thread_id: turn.thread_id.clone(),
        run_id: turn.run_id.clone(),
        reason: None,
    })
    .unwrap();
    assert_eq!(
        turn.stop(&launch),
        Err(CommandRejection::SubAgentNotWorking)
    );
    turn.finish(TerminalRunStatus::Interrupted);
    assert_eq!(
        turn.stop(&launch),
        Err(CommandRejection::SubAgentNotWorking)
    );
    assert_eq!(
        turn.message(&launch, &note, "hi"),
        Err(CommandRejection::SubAgentNotWorking)
    );

    let mut elsewhere = Turn::new();
    elsewhere.thread_id = ThreadId::new();
    assert_eq!(
        elsewhere.stop(&launch),
        Err(CommandRejection::ThreadMissing)
    );
}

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
        // Written as typed, and no part of the conversation.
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
    // Even once the sub-agent is done, the retry is not an error.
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
    // Taken for a retry, each of these would be lost without a word.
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
fn a_turn_that_ends_leaves_nothing_of_it_open() {
    // Claude Code calls a command that runs "pending".
    for status in [
        TerminalRunStatus::Completed,
        TerminalRunStatus::Failed,
        TerminalRunStatus::Interrupted,
    ] {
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
            payload: Some(json!({ "stoppable": true, "agent": "explorer" })),
            append_text: false,
        })
        .unwrap();
        let waiting = turn.call(Some(&launch), TurnItemStatus::Pending);
        assert!(turn.item(&launch).stoppable());
        turn.stop(&launch).unwrap();
        turn.finish(status);
        assert!(!turn.item(&waiting).status.is_open());
        let launch = turn.item(&launch);
        assert!(!launch.status.is_open());
        assert!(!launch.stoppable() && !launch.stop_requested());
        assert_eq!(launch.payload.as_ref().unwrap()["agent"], "explorer");
    }
}

#[test]
fn a_sub_agent_with_only_a_pending_step_still_works() {
    let mut turn = Turn::new();
    let launch = turn.call(None, DONE);
    turn.update(&launch, LIVE);
    turn.call(Some(&launch), TurnItemStatus::Pending);
    turn.update(&launch, DONE);
    assert_eq!(turn.stop(&launch).unwrap().effects.len(), 1);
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
    // One that is being stopped will never read it.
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
        // The worker had one of them in hand and knows better.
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

    // A follow-up that joins the running turn moves behind what came first;
    // the notes to the sub-agent stay where they are.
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
    // Work below it is.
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
