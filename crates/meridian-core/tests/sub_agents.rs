//! Work a sub-agent does is recorded under the tool call that launched it,
//! never as the thread's own agent.

use chrono::{DateTime, TimeZone, Utc};
use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, ProviderRequestKind, RuntimeMode,
    RuntimeRequest, ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
};
use meridian_core::handoff::{MessageFiles, conversation};
use meridian_core::ids::{
    CommandId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId, TurnItemId,
};
use meridian_core::orchestration::{
    CommandRejection, OrchestrationCommand, Orchestrator, TerminalRunStatus,
};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

struct Turn {
    state: ThreadState,
    thread_id: ThreadId,
    run_id: RunId,
}

struct Step<'a> {
    kind: TurnItemKind,
    status: TurnItemStatus,
    title: Option<&'a str>,
    text: Option<&'a str>,
}

const TOOL: Step<'static> = Step {
    kind: TurnItemKind::ToolCall,
    status: TurnItemStatus::Completed,
    title: Some("Explore the parser"),
    text: None,
};

impl Turn {
    fn new() -> Self {
        let thread_id = ThreadId::new();
        let mut turn = Self {
            state: ThreadState::default(),
            thread_id: thread_id.clone(),
            run_id: RunId::new(),
        };
        turn.apply(OrchestrationCommand::ThreadCreate {
            command_id: CommandId::new(),
            thread_id,
            project_id: ProjectId::new(),
            title: "Thread".into(),
            model_selection: ModelSelection {
                provider_instance_id: "replay".into(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::ApprovalRequired,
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

    fn begin(&mut self, text: &str) {
        self.apply(OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            message_id: MessageId::new(),
            text: text.into(),
            attachments: vec![],
            output_schema: None,
        })
        .unwrap();
        self.run_id = self.state.runs.last().unwrap().id.clone();
        self.apply(OrchestrationCommand::ProviderTurnStarted {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
        })
        .unwrap();
    }

    fn apply(&mut self, command: OrchestrationCommand) -> Result<(), CommandRejection> {
        let decision = Orchestrator::decide(&self.state, &command, now())?;
        for event in &decision.events {
            self.state.apply(event);
        }
        Ok(())
    }

    fn update(
        &mut self,
        id: &TurnItemId,
        parent: Option<&TurnItemId>,
        step: Step<'_>,
    ) -> Result<(), CommandRejection> {
        self.apply(OrchestrationCommand::ProviderTurnItemUpdate {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            item_id: id.clone(),
            parent_item_id: parent.cloned(),
            kind: step.kind,
            status: step.status,
            title: step.title.map(str::to_owned),
            text: step.text.map(str::to_owned),
            payload: None,
            append_text: false,
        })
    }

    fn launch(&mut self) -> TurnItemId {
        let id = TurnItemId::new();
        self.update(&id, None, TOOL).unwrap();
        id
    }

    fn ask(&mut self, parent: Option<&TurnItemId>) -> RuntimeRequest {
        self.apply(OrchestrationCommand::ProviderPermissionRequest {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            request_id: RuntimeRequestId::new(),
            parent_item_id: parent.cloned(),
            kind: ProviderRequestKind::Command,
            prompt: "Run `make`".into(),
            payload: None,
        })
        .unwrap();
        self.state.runtime_requests.last().unwrap().clone()
    }

    fn finish(&mut self, status: TerminalRunStatus) {
        self.apply(OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            status,
            error: None,
        })
        .unwrap();
    }

    fn item(&self, id: &TurnItemId) -> &TurnItem {
        self.state
            .turn_items
            .iter()
            .find(|item| item.id == *id)
            .unwrap()
    }
}

#[test]
fn items_keep_the_launch_they_first_appeared_under() {
    let mut turn = Turn::new();
    let first = turn.launch();
    let second = turn.launch();
    let child = TurnItemId::new();
    turn.update(&child, Some(&first), TOOL).unwrap();
    // Later updates may omit the launch or name another one.
    turn.update(&child, None, TOOL).unwrap();
    assert_eq!(turn.item(&child).parent_item_id.as_ref(), Some(&first));
    turn.update(&child, Some(&second), TOOL).unwrap();
    assert_eq!(turn.item(&child).parent_item_id.as_ref(), Some(&first));
    // What the thread's own agent did cannot be handed to a sub-agent later.
    turn.update(&second, Some(&first), TOOL).unwrap();
    assert_eq!(turn.item(&second).parent_item_id, None);
}

#[test]
fn a_launch_must_be_a_tool_call_already_in_the_same_turn() {
    let mut turn = Turn::new();
    let earlier = turn.launch();
    let thought = TurnItemId::new();
    let itself = TurnItemId::new();
    turn.update(
        &thought,
        None,
        Step {
            kind: TurnItemKind::Reasoning,
            ..TOOL
        },
    )
    .unwrap();
    turn.finish(TerminalRunStatus::Completed);
    turn.begin("again");
    let before = turn.state.clone();
    for parent in [&TurnItemId::new(), &itself, &thought, &earlier] {
        assert_eq!(
            turn.update(&itself, Some(parent), TOOL),
            Err(CommandRejection::ParentItemMissing)
        );
    }
    assert_eq!(turn.state, before);
}

#[test]
fn sub_agents_nest_and_settle_with_the_turn() {
    for (status, expected) in [
        (TerminalRunStatus::Completed, TurnItemStatus::Completed),
        (TerminalRunStatus::Failed, TurnItemStatus::Failed),
        (TerminalRunStatus::Interrupted, TurnItemStatus::Cancelled),
    ] {
        let mut turn = Turn::new();
        let outer = turn.launch();
        let inner = TurnItemId::new();
        let reply = TurnItemId::new();
        let streaming = |kind| Step {
            kind,
            status: TurnItemStatus::Streaming,
            title: None,
            text: Some("working"),
        };
        turn.update(&inner, Some(&outer), streaming(TurnItemKind::ToolCall))
            .unwrap();
        turn.update(
            &reply,
            Some(&inner),
            streaming(TurnItemKind::AssistantMessage),
        )
        .unwrap();
        turn.finish(status);
        assert_eq!(turn.item(&inner).status, expected);
        assert_eq!(turn.item(&reply).status, expected);
        assert_eq!(turn.item(&reply).parent_item_id.as_ref(), Some(&inner));
        // Sub-agent prose is activity; the conversation holds none of it.
        assert_eq!(turn.state.messages.len(), 1);
    }
}

#[test]
fn a_request_names_its_sub_agent_and_survives_an_unknown_one() {
    let mut turn = Turn::new();
    let launch = turn.launch();
    assert_eq!(turn.ask(None).parent_item_id, None);
    assert_eq!(turn.ask(Some(&launch)).parent_item_id, Some(launch.clone()));
    let unknown = turn.ask(Some(&TurnItemId::new()));
    assert_eq!(unknown.parent_item_id, None);
    assert_eq!(unknown.resolved_at, None);

    let request = turn.ask(Some(&launch));
    turn.apply(OrchestrationCommand::PermissionResolve {
        command_id: CommandId::new(),
        thread_id: turn.thread_id.clone(),
        request_id: request.id.clone(),
        decision: PermissionDecision::Accept,
    })
    .unwrap();
    let resolved = turn.state.runtime_requests.last().unwrap();
    assert_eq!(resolved.decision, Some(PermissionDecision::Accept));
    assert_eq!(resolved.parent_item_id, Some(launch));
}

#[test]
fn records_without_a_launch_read_and_write_as_before() {
    let mut turn = Turn::new();
    let launch = turn.launch();
    let child = TurnItemId::new();
    turn.update(&child, Some(&launch), TOOL).unwrap();
    let request = turn.ask(None);

    let own = serde_json::to_value(turn.item(&launch)).unwrap();
    assert!(own.get("parent_item_id").is_none());
    assert_eq!(
        serde_json::from_value::<TurnItem>(own).unwrap(),
        *turn.item(&launch)
    );
    let nested = serde_json::to_value(turn.item(&child)).unwrap();
    assert_eq!(nested["parent_item_id"], launch.as_str());
    assert_eq!(
        serde_json::from_value::<TurnItem>(nested).unwrap(),
        *turn.item(&child)
    );
    let request_json = serde_json::to_value(&request).unwrap();
    assert!(request_json.get("parent_item_id").is_none());
    assert_eq!(
        serde_json::from_value::<RuntimeRequest>(request_json).unwrap(),
        request
    );
}

#[test]
fn a_restored_agent_is_not_told_it_said_what_its_sub_agent_said() {
    let mut turn = Turn::new();
    let launch = turn.launch();
    let mut under = |kind, title, text| {
        turn.update(
            &TurnItemId::new(),
            Some(&launch),
            Step {
                kind,
                status: TurnItemStatus::Completed,
                title,
                text: Some(text),
            },
        )
        .unwrap();
    };
    under(TurnItemKind::AssistantMessage, None, "The lexer is fine.");
    under(TurnItemKind::Plan, Some("Plan"), "[ ] read tokens");
    for _ in 0..40 {
        under(TurnItemKind::ToolCall, Some("Read lexer.rs"), "fn next()");
    }
    let output = "o".repeat(900);
    turn.update(
        &TurnItemId::new(),
        None,
        Step {
            title: Some("cargo test"),
            text: Some(&output),
            ..TOOL
        },
    )
    .unwrap();
    for _ in 0..30 {
        turn.update(&TurnItemId::new(), Some(&launch), TOOL)
            .unwrap();
    }
    turn.finish(TerminalRunStatus::Completed);
    turn.begin("next");
    let history = conversation(
        &turn.state,
        &turn.run_id,
        "replay",
        "/work",
        &MessageFiles::new(),
    )
    .history
    .unwrap();
    assert!(history.contains("Sub-agent: The lexer is fine."));
    assert!(!history.contains("You: The lexer is fine."));
    assert!(history.contains("Sub-agent's plan:\n[ ] read tokens"));
    assert!(history.contains("Sub-agent tool call: Read lexer.rs"));
    assert!(history.contains("\n\nTool call: Explore the parser"));
    // The agent's own recent call keeps its whole output, however many calls
    // its sub-agent made after it.
    assert!(history.contains(&output));
}
