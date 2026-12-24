#[path = "orchestration_decisions/endings.rs"]
mod endings;
#[path = "orchestration_decisions/input.rs"]
mod input;
#[path = "orchestration_decisions/steering.rs"]
mod steering;

use chrono::{TimeZone, Utc};
use meridian_core::domain::{
    Attachment, InteractionMode, ModelSelection, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CommandId, EventId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, DomainEvent, DomainEventKind, EffectIntent, MessageInput,
    OrchestrationCommand, Orchestrator, TerminalRunStatus,
};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

fn selection() -> ModelSelection {
    ModelSelection {
        provider_instance_id: "replay".to_owned(),
        model: Some("replay-small".to_owned()),
        options: Default::default(),
    }
}

fn create_command(
    thread_id: ThreadId,
    initial_message: Option<MessageInput>,
) -> OrchestrationCommand {
    OrchestrationCommand::ThreadCreate {
        command_id: CommandId::new(),
        thread_id,
        project_id: ProjectId::new(),
        title: "Test thread".to_owned(),
        model_selection: selection(),
        runtime_mode: RuntimeMode::FullAccess,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        initial_message,
    }
}

fn apply(state: &mut ThreadState, decision: &CommandDecision) {
    for event in &decision.events {
        state.apply(event);
    }
}

fn started_thread() -> (ThreadState, ThreadId, meridian_core::ids::RunId) {
    let thread_id = ThreadId::new();
    let mut state = ThreadState::default();
    let create = Orchestrator::decide(
        &state,
        &create_command(
            thread_id.clone(),
            Some(MessageInput {
                message_id: MessageId::new(),
                text: "go".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        ),
        now(),
    )
    .unwrap();
    apply(&mut state, &create);
    let run_id = state.runs[0].id.clone();
    (state, thread_id, run_id)
}

fn start_turn(state: &ThreadState, thread_id: &ThreadId) -> CommandDecision {
    Orchestrator::decide(
        state,
        &OrchestrationCommand::ProviderTurnStarted {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: state.runs[0].id.clone(),
        },
        now(),
    )
    .unwrap()
}

fn finish_turn(state: &ThreadState, thread_id: &ThreadId) -> CommandDecision {
    Orchestrator::decide(
        state,
        &OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: state.runs[0].id.clone(),
            status: TerminalRunStatus::Completed,
            error: None,
        },
        now(),
    )
    .unwrap()
}

fn tool_update(
    state: &mut ThreadState,
    thread_id: &ThreadId,
    run_id: &meridian_core::ids::RunId,
    item_id: &meridian_core::ids::TurnItemId,
    kind: meridian_core::domain::TurnItemKind,
    text: &str,
    append_text: bool,
) {
    let decision = Orchestrator::decide(
        state,
        &OrchestrationCommand::ProviderTurnItemUpdate {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            item_id: item_id.clone(),
            parent_item_id: None,
            kind,
            status: meridian_core::domain::TurnItemStatus::Streaming,
            title: None,
            text: Some(text.to_owned()),
            payload: None,
            append_text,
        },
        now(),
    )
    .unwrap();
    apply(state, &decision);
}

#[test]
fn command_accessors_expose_the_submitted_message_identity_and_type() {
    let thread_id = ThreadId::new();
    let message_id = MessageId::new();
    let attachment = Attachment {
        name: "repro.log".to_owned(),
        media_type: "text/plain".to_owned(),
        size: 3,
        sha256: "fixture".to_owned(),
    };
    let dispatch_command_id = CommandId::new();
    let dispatch = OrchestrationCommand::MessageDispatch {
        command_id: dispatch_command_id.clone(),
        thread_id: thread_id.clone(),
        message_id: message_id.clone(),
        text: "inspect this".to_owned(),
        attachments: vec![attachment.clone()],
        output_schema: None,
    };
    let (id, text, attachments) = dispatch.submitted_message().unwrap();
    assert_eq!(id, &message_id);
    assert_eq!(text, "inspect this");
    assert_eq!(attachments, std::slice::from_ref(&attachment));
    assert_eq!(dispatch.command_type(), "message.dispatch");
    assert_eq!(dispatch.thread_id(), &thread_id);
    assert_eq!(dispatch.command_id(), &dispatch_command_id);

    let steer = OrchestrationCommand::MessageSteer {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        message_id: message_id.clone(),
        text: "steer".to_owned(),
        attachments: vec![attachment.clone()],
        target_run_id: meridian_core::ids::RunId::new(),
    };
    assert!(steer.submitted_message().is_some());

    let create = create_command(
        thread_id,
        Some(MessageInput {
            message_id: message_id.clone(),
            text: "create".to_owned(),
            attachments: vec![attachment],
            output_schema: None,
        }),
    );
    let (id, text, attachments) = create.submitted_message().unwrap();
    assert_eq!(id, &message_id);
    assert_eq!(text, "create");
    assert_eq!(attachments.len(), 1);
    assert_eq!(create.command_type(), "thread.create");
}

#[test]
fn a_worktree_path_makes_thread_creation_isolated_even_without_the_flag() {
    let thread_id = ThreadId::new();
    let mut command = create_command(thread_id, None);
    let OrchestrationCommand::ThreadCreate {
        worktree_path,
        worktree_isolation,
        ..
    } = &mut command
    else {
        unreachable!()
    };
    *worktree_path = Some("/tmp/thread-worktree".to_owned());
    *worktree_isolation = false;
    let decision = Orchestrator::decide(&ThreadState::default(), &command, now()).unwrap();
    let DomainEventKind::ThreadCreated { thread } = &decision.events[0].kind else {
        panic!("expected the thread event")
    };
    assert!(thread.worktree_isolation);
}

#[test]
fn attachment_user_items_carry_the_message_reference_payload() {
    let thread_id = ThreadId::new();
    let decision = Orchestrator::decide(
        &ThreadState::default(),
        &create_command(
            thread_id,
            Some(MessageInput {
                message_id: MessageId::new(),
                text: "look".to_owned(),
                attachments: vec![Attachment {
                    name: "repro.log".to_owned(),
                    media_type: "text/plain".to_owned(),
                    size: 3,
                    sha256: "fixture".to_owned(),
                }],
                output_schema: None,
            }),
        ),
        now(),
    )
    .unwrap();
    let item_event = decision
        .events
        .iter()
        .find_map(|event| match &event.kind {
            DomainEventKind::TurnItemUpdated { item } => Some(item),
            _ => None,
        })
        .unwrap();
    assert!(item_event.payload.is_some());
}

#[test]
fn user_item_reordering_is_replayed_in_ordinal_order() {
    let (mut state, thread_id, run_id) = started_thread();
    let tool = meridian_core::ids::TurnItemId::new();
    tool_update(
        &mut state,
        &thread_id,
        &run_id,
        &tool,
        meridian_core::domain::TurnItemKind::ToolCall,
        "ls",
        false,
    );
    let mut moved = state.turn_items[0].clone();
    moved.ordinal = 5;
    state.apply(&DomainEvent {
        id: EventId::new(),
        thread_id: thread_id.clone(),
        run_id: Some(run_id.clone()),
        occurred_at: now(),
        kind: DomainEventKind::TurnItemUpdated { item: moved },
    });
    assert_eq!(state.turn_items[0].id, tool);
    assert_eq!(
        state.turn_items[1].kind,
        meridian_core::domain::TurnItemKind::UserMessage
    );

    let mut tool_item = state.turn_items[0].clone();
    tool_item.ordinal = 9;
    let before = state
        .turn_items
        .iter()
        .map(|item| item.id.clone())
        .collect::<Vec<_>>();
    state.apply(&DomainEvent {
        id: EventId::new(),
        thread_id,
        run_id: Some(run_id),
        occurred_at: now(),
        kind: DomainEventKind::TurnItemUpdated { item: tool_item },
    });
    let after = state
        .turn_items
        .iter()
        .map(|item| item.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        before, after,
        "only user-message moves reorder the timeline"
    );
}

#[test]
fn title_generation_is_not_scheduled_for_an_already_generated_revision() {
    let thread_id = ThreadId::new();
    let text = "Investigate the OAuth callback regression";
    let mut command = create_command(
        thread_id.clone(),
        Some(MessageInput {
            message_id: MessageId::new(),
            text: text.to_owned(),
            attachments: vec![],
            output_schema: None,
        }),
    );
    let OrchestrationCommand::ThreadCreate { title, .. } = &mut command else {
        unreachable!()
    };
    *title = meridian_core::title::derive_title(text);
    let mut state = ThreadState::default();
    let create = Orchestrator::decide(&state, &command, now()).unwrap();
    apply(&mut state, &create);
    state
        .thread
        .as_mut()
        .unwrap()
        .title_state
        .generated_revision = 1;
    let finish = finish_turn(&state, &thread_id);
    assert!(
        !finish
            .effects
            .iter()
            .any(|effect| matches!(effect, EffectIntent::GenerateThreadTitle { .. }))
    );
}

fn thread_update_command(
    thread_id: ThreadId,
    model_selection: Option<ModelSelection>,
    worktree_path: Option<String>,
) -> OrchestrationCommand {
    OrchestrationCommand::ThreadUpdate {
        command_id: CommandId::new(),
        thread_id,
        title: None,
        model_selection,
        runtime_mode: None,
        interaction_mode: None,
        worktree_isolation: None,
        branch: None,
        worktree_path,
    }
}

#[test]
fn a_worktree_path_makes_a_thread_update_isolated_even_without_the_flag() {
    let (mut state, thread_id, _) = started_thread();
    let update = thread_update_command(thread_id, None, Some("/tmp/meridian-worktree".to_owned()));
    let decision = Orchestrator::decide(&state, &update, now()).unwrap();
    apply(&mut state, &decision);
    assert!(state.thread.as_ref().unwrap().worktree_isolation);
}
