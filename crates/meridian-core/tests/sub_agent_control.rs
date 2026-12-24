#[path = "sub_agent_control/messages.rs"]
mod messages;
#[path = "sub_agent_control/stops.rs"]
mod stops;

use chrono::{DateTime, Duration, TimeZone, Utc};
use meridian_core::domain::{
    InteractionMode, ModelSelection, RuntimeMode, ThreadState, TurnItem, TurnItemKind,
    TurnItemStatus,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, OrchestrationCommand, Orchestrator, SubAgentMessageOutcome,
    TerminalRunStatus,
};
use serde_json::json;

type Decided = Result<CommandDecision, CommandRejection>;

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
fn a_turn_that_ends_leaves_nothing_of_it_open() {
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
