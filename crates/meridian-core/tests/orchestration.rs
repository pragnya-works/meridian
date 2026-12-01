use chrono::{TimeZone, Utc};
use meridian_core::domain::{InteractionMode, MessageRole, ModelSelection, RunStatus, RuntimeMode};
use meridian_core::domain::{Message, ThreadState};
use meridian_core::ids::{CommandId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, DomainEventKind, EffectIntent, MessageInput, OrchestrationCommand,
    Orchestrator, TerminalRunStatus,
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
        initial_message,
    }
}

fn apply(state: &mut ThreadState, decision: &CommandDecision) {
    for event in &decision.events {
        match &event.kind {
            DomainEventKind::ThreadCreated { thread }
            | DomainEventKind::ThreadUpdated { thread } => {
                state.thread = Some(thread.clone());
            }
            DomainEventKind::MessageUpdated { message } => {
                upsert(&mut state.messages, message, |a, b| a.id == b.id)
            }
            DomainEventKind::RunUpdated { run } => {
                upsert(&mut state.runs, run, |a, b| a.id == b.id)
            }
            DomainEventKind::TurnItemUpdated { item } => {
                upsert(&mut state.turn_items, item, |a, b| a.id == b.id)
            }
            DomainEventKind::RuntimeRequestUpdated { request } => {
                upsert(&mut state.runtime_requests, request, |a, b| a.id == b.id)
            }
        }
    }
}

fn upsert<T: Clone>(items: &mut Vec<T>, item: &T, eq: impl Fn(&T, &T) -> bool) {
    if let Some(existing) = items.iter_mut().find(|existing| eq(existing, item)) {
        *existing = item.clone();
    } else {
        items.push(item.clone());
    }
}

#[test]
fn thread_create_commits_initial_message_and_run_atomically() {
    let thread_id = ThreadId::new();
    let decision = Orchestrator::decide(
        &ThreadState::default(),
        &create_command(
            thread_id,
            Some(MessageInput {
                message_id: MessageId::new(),
                text: "Implement the harness".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        ),
        now(),
    )
    .unwrap();

    assert_eq!(decision.events.len(), 4);
    assert_eq!(decision.effects.len(), 1);
    assert!(matches!(
        decision.effects[0],
        EffectIntent::StartProviderTurn { .. }
    ));

    let mut state = ThreadState::default();
    apply(&mut state, &decision);
    assert!(state.thread.is_some());
    assert_eq!(state.messages[0].role, MessageRole::User);
    assert_eq!(state.runs[0].status, RunStatus::Queued);
    assert_eq!(state.runs[0].ordinal, 1);
}

#[test]
fn dispatching_a_message_creates_a_durable_queued_run() {
    let thread_id = ThreadId::new();
    let mut state = ThreadState::default();
    let first =
        Orchestrator::decide(&state, &create_command(thread_id.clone(), None), now()).unwrap();
    apply(&mut state, &first);

    let decision = Orchestrator::decide(
        &state,
        &OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id,
            message_id: MessageId::new(),
            text: "hello".to_owned(),
            attachments: vec![],
            output_schema: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &decision);

    assert_eq!(state.runs.len(), 1);
    assert_eq!(state.runs[0].status, RunStatus::Queued);
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.turn_items.len(), 1);
}

#[test]
fn assistant_deltas_append_and_completion_settles_open_items() {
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
    let assistant_id = MessageId::new();

    for text in ["hello", " world"] {
        let delta = Orchestrator::decide(
            &state,
            &OrchestrationCommand::ProviderAssistantMessage {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                message_id: assistant_id.clone(),
                text: text.to_owned(),
                delta: true,
            },
            now(),
        )
        .unwrap();
        apply(&mut state, &delta);
    }

    let assistant = state
        .messages
        .iter()
        .find(|message: &&Message| message.id == assistant_id)
        .unwrap();
    assert_eq!(assistant.text, "hello world");

    let finish = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &finish);

    assert_eq!(state.runs[0].status, RunStatus::Completed);
    assert!(
        state
            .messages
            .iter()
            .all(|message| message.status != meridian_core::domain::MessageStatus::Streaming)
    );
    assert!(
        state
            .turn_items
            .iter()
            .all(|item| item.status != meridian_core::domain::TurnItemStatus::Streaming)
    );
    assert!(
        finish
            .effects
            .iter()
            .any(|effect| matches!(effect, EffectIntent::CaptureCheckpoint { .. }))
    );
}

#[test]
fn duplicate_thread_create_is_rejected() {
    let thread_id = ThreadId::new();
    let mut state = ThreadState::default();
    let command = create_command(thread_id, None);
    let decision = Orchestrator::decide(&state, &command, now()).unwrap();
    apply(&mut state, &decision);

    assert!(Orchestrator::decide(&state, &command, now()).is_err());
}

#[test]
fn provider_turn_items_upsert_without_reordering_existing_work() {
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
    let item_id = meridian_core::ids::TurnItemId::new();

    for status in [
        meridian_core::domain::TurnItemStatus::Streaming,
        meridian_core::domain::TurnItemStatus::Completed,
    ] {
        let decision = Orchestrator::decide(
            &state,
            &OrchestrationCommand::ProviderTurnItemUpdate {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                item_id: item_id.clone(),
                kind: meridian_core::domain::TurnItemKind::ToolCall,
                status,
                title: Some("Run tests".to_owned()),
                text: None,
                payload: None,
                append_text: false,
            },
            now(),
        )
        .unwrap();
        apply(&mut state, &decision);
    }

    let item = state
        .turn_items
        .iter()
        .find(|item| item.id == item_id)
        .unwrap();
    assert_eq!(item.ordinal, 2);
    assert_eq!(
        item.status,
        meridian_core::domain::TurnItemStatus::Completed
    );
    assert_eq!(item.title.as_deref(), Some("Run tests"));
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

fn assistant_text(
    state: &mut ThreadState,
    thread_id: &ThreadId,
    run_id: &meridian_core::ids::RunId,
    message_id: &MessageId,
    text: &str,
) {
    let decision = Orchestrator::decide(
        state,
        &OrchestrationCommand::ProviderAssistantMessage {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            message_id: message_id.clone(),
            text: text.to_owned(),
            delta: true,
        },
        now(),
    )
    .unwrap();
    apply(state, &decision);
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
fn assistant_messages_around_a_tool_call_keep_separate_ordered_items() {
    use meridian_core::domain::TurnItemKind;
    let (mut state, thread_id, run_id) = started_thread();
    let before = MessageId::new();
    let after = MessageId::new();
    let tool = meridian_core::ids::TurnItemId::new();

    assistant_text(&mut state, &thread_id, &run_id, &before, "Looking");
    assistant_text(&mut state, &thread_id, &run_id, &before, " around.");
    tool_update(
        &mut state,
        &thread_id,
        &run_id,
        &tool,
        TurnItemKind::ToolCall,
        "ls",
        false,
    );
    assistant_text(&mut state, &thread_id, &run_id, &after, "Done.");

    let mut items = state.turn_items.clone();
    items.sort_by_key(|item| item.ordinal);
    let timeline = items
        .iter()
        .map(|item| (item.kind.clone(), item.text.clone().unwrap_or_default()))
        .collect::<Vec<_>>();
    assert_eq!(
        timeline,
        vec![
            (TurnItemKind::UserMessage, "go".to_owned()),
            (TurnItemKind::AssistantMessage, "Looking around.".to_owned()),
            (TurnItemKind::ToolCall, "ls".to_owned()),
            (TurnItemKind::AssistantMessage, "Done.".to_owned()),
        ]
    );
}

#[test]
fn turn_item_append_text_accumulates_reasoning_stream() {
    use meridian_core::domain::TurnItemKind;
    let (mut state, thread_id, run_id) = started_thread();
    let reasoning = meridian_core::ids::TurnItemId::new();
    for chunk in ["Think", "ing ", "hard"] {
        tool_update(
            &mut state,
            &thread_id,
            &run_id,
            &reasoning,
            TurnItemKind::Reasoning,
            chunk,
            true,
        );
    }
    tool_update(
        &mut state,
        &thread_id,
        &run_id,
        &reasoning,
        TurnItemKind::Reasoning,
        "Replaced",
        false,
    );
    let item = state
        .turn_items
        .iter()
        .find(|item| item.id == reasoning)
        .unwrap();
    assert_eq!(item.text.as_deref(), Some("Replaced"));

    let other = meridian_core::ids::TurnItemId::new();
    for chunk in ["a", "b", "c"] {
        tool_update(
            &mut state,
            &thread_id,
            &run_id,
            &other,
            TurnItemKind::Reasoning,
            chunk,
            true,
        );
    }
    let item = state
        .turn_items
        .iter()
        .find(|item| item.id == other)
        .unwrap();
    assert_eq!(item.text.as_deref(), Some("abc"));
}

#[test]
fn interrupt_and_finish_cancel_open_approvals_for_the_run() {
    use meridian_core::domain::{PermissionDecision, ProviderRequestKind};
    use meridian_core::ids::RuntimeRequestId;
    for interrupt in [true, false] {
        let (mut state, thread_id, run_id) = started_thread();
        let request_id = RuntimeRequestId::new();
        let ask = Orchestrator::decide(
            &state,
            &OrchestrationCommand::ProviderPermissionRequest {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                request_id: request_id.clone(),
                kind: ProviderRequestKind::Command,
                prompt: "rm -rf build".to_owned(),
                payload: None,
            },
            now(),
        )
        .unwrap();
        apply(&mut state, &ask);
        let command = if interrupt {
            OrchestrationCommand::RunInterrupt {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                reason: None,
            }
        } else {
            OrchestrationCommand::ProviderTurnFinished {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                status: TerminalRunStatus::Failed,
                error: Some("agent exited".to_owned()),
            }
        };
        let decision = Orchestrator::decide(&state, &command, now()).unwrap();
        apply(&mut state, &decision);
        let request = &state.runtime_requests[0];
        assert!(request.resolved_at.is_some(), "interrupt={interrupt}");
        assert_eq!(request.decision, Some(PermissionDecision::Cancel));
    }
}
