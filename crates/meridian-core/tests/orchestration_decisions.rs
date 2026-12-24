use chrono::{TimeZone, Utc};
use meridian_core::domain::{
    Attachment, InteractionMode, ModelSelection, PermissionDecision, ProviderRequestKind,
    RunStatus, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CommandId, EventId, MessageId, ProjectId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, DomainEvent, DomainEventKind, EffectIntent, MessageInput,
    OrchestrationCommand, Orchestrator, SteerOutcome, TerminalRunStatus,
};
use meridian_core::user_input::{Answer, AnswerText, Answers, InputStatus};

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

fn question_payload() -> serde_json::Value {
    serde_json::json!({
        "questions": [{
            "id": "choice",
            "prompt": "Choose one",
            "options": [{"label": "One", "description": null}],
            "multiple": false,
            "required": true,
            "secret": false,
            "text": "alongside"
        }]
    })
}

fn add_user_input(
    state: &mut ThreadState,
    thread_id: &ThreadId,
    run_id: &meridian_core::ids::RunId,
) -> RuntimeRequestId {
    let request_id = RuntimeRequestId::new();
    let decision = Orchestrator::decide(
        state,
        &OrchestrationCommand::ProviderPermissionRequest {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            request_id: request_id.clone(),
            parent_item_id: None,
            kind: ProviderRequestKind::UserInput,
            prompt: "Choose".to_owned(),
            payload: Some(question_payload()),
        },
        now(),
    )
    .unwrap();
    apply(state, &decision);
    request_id
}

#[test]
fn user_input_requests_are_matched_by_id_thread_and_kind() {
    let (mut state, thread_id, run_id) = started_thread();
    let request_id = add_user_input(&mut state, &thread_id, &run_id);
    assert_eq!(state.runtime_requests[0].input_status, None);

    let duplicate = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderPermissionRequest {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            request_id: request_id.clone(),
            parent_item_id: None,
            kind: ProviderRequestKind::UserInput,
            prompt: "Choose".to_owned(),
            payload: Some(question_payload()),
        },
        now(),
    );
    assert_eq!(duplicate, Err(CommandRejection::RuntimeRequestMissing));

    for command in [
        OrchestrationCommand::UserInputResolve {
            command_id: CommandId::new(),
            thread_id: ThreadId::new(),
            request_id: request_id.clone(),
            answers: None,
        },
        OrchestrationCommand::UserInputResolve {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            request_id: RuntimeRequestId::new(),
            answers: None,
        },
    ] {
        assert_eq!(
            Orchestrator::decide(&state, &command, now()),
            Err(CommandRejection::RuntimeRequestMissing)
        );
    }

    let permission_id = RuntimeRequestId::new();
    let permission = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderPermissionRequest {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            request_id: permission_id.clone(),
            parent_item_id: None,
            kind: ProviderRequestKind::Command,
            prompt: "run tests".to_owned(),
            payload: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &permission);
    assert_eq!(
        Orchestrator::decide(
            &state,
            &OrchestrationCommand::UserInputResolve {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                request_id: permission_id,
                answers: None,
            },
            now(),
        ),
        Err(CommandRejection::RuntimeRequestMissing)
    );
}

#[test]
fn user_input_resolution_delivers_once_and_close_reports_confirmation() {
    let (mut state, thread_id, run_id) = started_thread();
    let request_id = add_user_input(&mut state, &thread_id, &run_id);
    let mut answers = Answers::new();
    answers.insert(
        "choice".to_owned(),
        Answer {
            choices: vec![0],
            text: Some(AnswerText("detail".to_owned())),
        },
    );
    let resolve = Orchestrator::decide(
        &state,
        &OrchestrationCommand::UserInputResolve {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            request_id: request_id.clone(),
            answers: Some(answers),
        },
        now(),
    )
    .unwrap();
    assert!(resolve.effects.iter().any(|effect| matches!(
        effect,
        EffectIntent::DeliverUserInput { request_id: id, .. } if *id == request_id
    )));
    apply(&mut state, &resolve);
    assert_eq!(
        state.runtime_requests[0].input_status,
        Some(InputStatus::Sending)
    );
    assert_eq!(
        Orchestrator::decide(
            &state,
            &OrchestrationCommand::UserInputResolve {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                request_id: request_id.clone(),
                answers: None,
            },
            now(),
        ),
        Err(CommandRejection::RuntimeRequestMissing)
    );

    let closed = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderUserInputClosed {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            request_id: request_id.clone(),
            status: InputStatus::Closed,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &closed);
    assert_eq!(
        state.runtime_requests[0].input_status,
        Some(InputStatus::Unconfirmed)
    );

    for status in [InputStatus::Sending, InputStatus::Skipped] {
        let ignored = Orchestrator::decide(
            &state,
            &OrchestrationCommand::ProviderUserInputClosed {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                request_id: request_id.clone(),
                status,
            },
            now(),
        )
        .unwrap();
        assert!(ignored.events.is_empty());
    }
}

#[test]
fn provider_input_close_marks_an_unsent_question_closed_and_a_sent_one_terminal() {
    for (initially_send, close, expected) in [
        (false, InputStatus::Closed, InputStatus::Closed),
        (true, InputStatus::Sent, InputStatus::Sent),
        (true, InputStatus::Skipped, InputStatus::Skipped),
    ] {
        let (mut state, thread_id, run_id) = started_thread();
        let request_id = add_user_input(&mut state, &thread_id, &run_id);
        if initially_send {
            let resolve = Orchestrator::decide(
                &state,
                &OrchestrationCommand::UserInputResolve {
                    command_id: CommandId::new(),
                    thread_id: thread_id.clone(),
                    request_id: request_id.clone(),
                    answers: None,
                },
                now(),
            )
            .unwrap();
            apply(&mut state, &resolve);
        }
        let decision = Orchestrator::decide(
            &state,
            &OrchestrationCommand::ProviderUserInputClosed {
                command_id: CommandId::new(),
                thread_id,
                request_id,
                status: close,
            },
            now(),
        )
        .unwrap();
        apply(&mut state, &decision);
        assert_eq!(state.runtime_requests[0].input_status, Some(expected));
    }
}

#[test]
fn permission_resolution_accepts_only_open_non_input_requests_once() {
    let (mut state, thread_id, run_id) = started_thread();
    let permission_id = RuntimeRequestId::new();
    let ask = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderPermissionRequest {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            request_id: permission_id.clone(),
            parent_item_id: None,
            kind: ProviderRequestKind::Command,
            prompt: "run tests".to_owned(),
            payload: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &ask);
    let resolve = OrchestrationCommand::PermissionResolve {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        request_id: permission_id.clone(),
        decision: PermissionDecision::Accept,
    };
    let decision = Orchestrator::decide(&state, &resolve, now()).unwrap();
    apply(&mut state, &decision);
    assert_eq!(
        state.runtime_requests[0].decision,
        Some(PermissionDecision::Accept)
    );
    assert_eq!(
        Orchestrator::decide(&state, &resolve, now()),
        Err(CommandRejection::RuntimeRequestMissing)
    );

    let input_id = add_user_input(&mut state, &thread_id, &run_id);
    assert_eq!(
        Orchestrator::decide(
            &state,
            &OrchestrationCommand::PermissionResolve {
                command_id: CommandId::new(),
                thread_id,
                request_id: input_id,
                decision: PermissionDecision::Accept,
            },
            now(),
        ),
        Err(CommandRejection::RuntimeRequestMissing)
    );
}

#[test]
fn interrupting_a_run_depends_on_its_exact_status() {
    let (mut state, thread_id, run_id) = started_thread();
    let interrupt = |run_id: meridian_core::ids::RunId| OrchestrationCommand::RunInterrupt {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id,
        reason: None,
    };

    let queued = Orchestrator::decide(&state, &interrupt(run_id.clone()), now()).unwrap();
    assert!(
        queued.effects.is_empty(),
        "a queued run is cancelled locally"
    );
    apply(&mut state, &queued);
    assert_eq!(state.runs[0].status, RunStatus::Cancelled);
    assert_eq!(
        Orchestrator::decide(&state, &interrupt(run_id.clone()), now()),
        Err(CommandRejection::RunAlreadyTerminal)
    );

    state.runs[0].status = RunStatus::Steering;
    assert_eq!(
        Orchestrator::decide(&state, &interrupt(run_id.clone()), now()),
        Err(CommandRejection::SteerInFlight)
    );
    state.runs[0].status = RunStatus::Interrupting;
    let idempotent = Orchestrator::decide(&state, &interrupt(run_id), now()).unwrap();
    assert!(idempotent.events.is_empty());
}

fn running_thread_with_followup() -> (
    ThreadState,
    ThreadId,
    meridian_core::ids::RunId,
    meridian_core::ids::RunId,
) {
    let (mut state, thread_id, target_run_id) = started_thread();
    let started = start_turn(&state, &thread_id);
    apply(&mut state, &started);
    let dispatch = Orchestrator::decide(
        &state,
        &OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "follow up".to_owned(),
            attachments: vec![],
            output_schema: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &dispatch);
    let followup_run_id = state
        .runs
        .iter()
        .find(|run| run.id != target_run_id)
        .unwrap()
        .id
        .clone();
    (state, thread_id, target_run_id, followup_run_id)
}

#[test]
fn steering_effects_require_the_target_to_be_the_running_turn() {
    let (state, thread_id, target_run_id, _) = running_thread_with_followup();
    let steer = Orchestrator::decide(
        &state,
        &OrchestrationCommand::MessageSteer {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "steer now".to_owned(),
            attachments: vec![],
            target_run_id: target_run_id.clone(),
        },
        now(),
    )
    .unwrap();
    assert!(steer.effects.iter().any(|effect| matches!(
        effect,
        EffectIntent::SteerProviderTurn { target_run_id: id, .. } if *id == target_run_id
    )));

    let (queued_state, queued_thread, queued_target) = started_thread();
    let queued_steer = Orchestrator::decide(
        &queued_state,
        &OrchestrationCommand::MessageSteer {
            command_id: CommandId::new(),
            thread_id: queued_thread,
            message_id: MessageId::new(),
            text: "too early".to_owned(),
            attachments: vec![],
            target_run_id: queued_target,
        },
        now(),
    )
    .unwrap();
    assert!(
        !queued_steer
            .effects
            .iter()
            .any(|effect| matches!(effect, EffectIntent::SteerProviderTurn { .. }))
    );
}

#[test]
fn queued_steering_starts_only_for_the_live_target_run() {
    let (mut state, thread_id, target_run_id, followup_run_id) = running_thread_with_followup();
    let steer = Orchestrator::decide(
        &state,
        &OrchestrationCommand::RunSteerQueued {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: followup_run_id.clone(),
            target_run_id: target_run_id.clone(),
        },
        now(),
    )
    .unwrap();
    assert!(steer.effects.iter().any(|effect| matches!(
        effect,
        EffectIntent::SteerProviderTurn { run_id, target_run_id: target, .. }
            if *run_id == followup_run_id && *target == target_run_id
    )));

    state
        .runs
        .iter_mut()
        .find(|run| run.id == target_run_id)
        .unwrap()
        .status = RunStatus::Waiting;
    let not_running = Orchestrator::decide(
        &state,
        &OrchestrationCommand::RunSteerQueued {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: followup_run_id.clone(),
            target_run_id: target_run_id.clone(),
        },
        now(),
    )
    .unwrap();
    assert!(not_running.effects.is_empty());

    state
        .runs
        .iter_mut()
        .find(|run| run.id == target_run_id)
        .unwrap()
        .status = RunStatus::Running;
    state
        .runs
        .iter_mut()
        .find(|run| run.id == followup_run_id)
        .unwrap()
        .status = RunStatus::Running;
    assert_eq!(
        Orchestrator::decide(
            &state,
            &OrchestrationCommand::RunSteerQueued {
                command_id: CommandId::new(),
                thread_id,
                run_id: followup_run_id,
                target_run_id,
            },
            now(),
        ),
        Err(CommandRejection::RunNotQueued)
    );
}

fn steering_state() -> (
    ThreadState,
    ThreadId,
    meridian_core::ids::RunId,
    meridian_core::ids::RunId,
) {
    let (mut state, thread_id, target_run_id, followup_run_id) = running_thread_with_followup();
    let started = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderSteerStarted {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: followup_run_id.clone(),
            target_run_id: target_run_id.clone(),
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &started);
    (state, thread_id, target_run_id, followup_run_id)
}

#[test]
fn delivered_steering_completes_the_followup_into_the_target_turn() {
    let (mut state, thread_id, target_run_id, followup_run_id) = steering_state();
    let settled = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderSteerSettled {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: followup_run_id.clone(),
            target_run_id: target_run_id.clone(),
            outcome: SteerOutcome::Delivered,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &settled);
    let followup = state
        .runs
        .iter()
        .find(|run| run.id == followup_run_id)
        .unwrap();
    assert_eq!(followup.status, RunStatus::Completed);
    assert_eq!(
        followup
            .metadata
            .get("steered_into")
            .and_then(|value| value.as_str()),
        Some(target_run_id.to_string().as_str())
    );
    let message = state
        .messages
        .iter()
        .find(|message| message.text == "follow up")
        .unwrap();
    assert_eq!(message.run_id.as_ref(), Some(&target_run_id));
    assert_eq!(
        message.status,
        meridian_core::domain::MessageStatus::Completed
    );
    let item = state
        .turn_items
        .iter()
        .find(|item| {
            item.kind == meridian_core::domain::TurnItemKind::UserMessage
                && item.text.as_deref() == Some("follow up")
        })
        .unwrap();
    assert_eq!(item.run_id.as_ref(), Some(&target_run_id));
    assert_eq!(
        item.status,
        meridian_core::domain::TurnItemStatus::Completed
    );
}

#[test]
fn failed_or_requeued_steering_keep_distinct_message_states() {
    for (outcome, run_status, message_status, moves_to_target) in [
        (
            SteerOutcome::Failed("provider rejected".to_owned()),
            RunStatus::Failed,
            meridian_core::domain::MessageStatus::Failed,
            false,
        ),
        (
            SteerOutcome::Queue,
            RunStatus::Queued,
            meridian_core::domain::MessageStatus::Completed,
            false,
        ),
    ] {
        let (mut state, thread_id, target_run_id, followup_run_id) = steering_state();
        let settled = Orchestrator::decide(
            &state,
            &OrchestrationCommand::ProviderSteerSettled {
                command_id: CommandId::new(),
                thread_id,
                run_id: followup_run_id.clone(),
                target_run_id: target_run_id.clone(),
                outcome,
            },
            now(),
        )
        .unwrap();
        apply(&mut state, &settled);
        let followup = state
            .runs
            .iter()
            .find(|run| run.id == followup_run_id)
            .unwrap();
        assert_eq!(followup.status, run_status);
        let message = state
            .messages
            .iter()
            .find(|message| message.text == "follow up")
            .unwrap();
        assert_eq!(message.status, message_status);
        assert_eq!(
            message.run_id.as_ref() == Some(&target_run_id),
            moves_to_target
        );
    }
}

#[test]
fn interruption_pauses_and_settling_the_last_followup_resumes_the_queue() {
    let (mut state, thread_id, target_run_id, followup_run_id) = running_thread_with_followup();
    let interrupt = Orchestrator::decide(
        &state,
        &OrchestrationCommand::RunInterrupt {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: target_run_id,
            reason: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &interrupt);
    assert!(state.thread.as_ref().unwrap().queue_paused);

    let cancel = Orchestrator::decide(
        &state,
        &OrchestrationCommand::RunCancelQueued {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: followup_run_id,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &cancel);
    assert!(!state.thread.as_ref().unwrap().queue_paused);
}

#[test]
fn only_unsuccessful_or_interrupted_finishes_pause_a_pending_queue() {
    for (status, run_state, should_pause) in [
        (TerminalRunStatus::Completed, RunStatus::Running, false),
        (TerminalRunStatus::Failed, RunStatus::Running, true),
        (TerminalRunStatus::Completed, RunStatus::Interrupting, true),
    ] {
        let (mut state, thread_id, target_run_id, _) = running_thread_with_followup();
        state
            .runs
            .iter_mut()
            .find(|run| run.id == target_run_id)
            .unwrap()
            .status = run_state;
        let finish = Orchestrator::decide(
            &state,
            &OrchestrationCommand::ProviderTurnFinished {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: target_run_id,
                status,
                error: None,
            },
            now(),
        )
        .unwrap();
        let pauses = finish.events.iter().any(|event| {
            matches!(
                &event.kind,
                DomainEventKind::ThreadUpdated { thread } if thread.queue_paused
            )
        });
        assert_eq!(pauses, should_pause);
    }
}

#[test]
fn terminal_runs_auto_cancel_new_permission_requests_and_close_new_questions() {
    for (kind, decision, input_status) in [
        (
            ProviderRequestKind::Command,
            Some(PermissionDecision::Cancel),
            None,
        ),
        (
            ProviderRequestKind::UserInput,
            None,
            Some(InputStatus::Closed),
        ),
    ] {
        let (mut state, thread_id, run_id) = started_thread();
        state.runs[0].status = RunStatus::Failed;
        let payload = (kind == ProviderRequestKind::UserInput).then(question_payload);
        let request = Orchestrator::decide(
            &state,
            &OrchestrationCommand::ProviderPermissionRequest {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id,
                request_id: RuntimeRequestId::new(),
                parent_item_id: None,
                kind,
                prompt: "too late".to_owned(),
                payload,
            },
            now(),
        )
        .unwrap();
        apply(&mut state, &request);
        assert_eq!(state.runtime_requests[0].decision, decision);
        assert_eq!(state.runtime_requests[0].input_status, input_status);
        assert!(state.runtime_requests[0].resolved_at.is_some());
    }

    let (state, thread_id, run_id) = started_thread();
    assert_eq!(
        Orchestrator::decide(
            &state,
            &OrchestrationCommand::ProviderPermissionRequest {
                command_id: CommandId::new(),
                thread_id,
                run_id,
                request_id: RuntimeRequestId::new(),
                parent_item_id: None,
                kind: ProviderRequestKind::UserInput,
                prompt: "invalid".to_owned(),
                payload: Some(serde_json::json!({"questions": []})),
            },
            now(),
        ),
        Err(CommandRejection::InvalidUserInput)
    );
}

#[test]
fn cancelling_a_run_marks_unsent_input_closed_and_sent_input_unconfirmed() {
    let (mut state, thread_id, run_id) = started_thread();
    let unsent = add_user_input(&mut state, &thread_id, &run_id);
    let sent = add_user_input(&mut state, &thread_id, &run_id);
    let resolve = Orchestrator::decide(
        &state,
        &OrchestrationCommand::UserInputResolve {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            request_id: sent.clone(),
            answers: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &resolve);
    let finish = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            status: TerminalRunStatus::Failed,
            error: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &finish);
    let status = |id| {
        state
            .runtime_requests
            .iter()
            .find(|request| request.id == id)
            .unwrap()
            .input_status
    };
    assert_eq!(status(unsent), Some(InputStatus::Closed));
    assert_eq!(status(sent), Some(InputStatus::Unconfirmed));
}

#[test]
fn invalid_answers_are_rejected_before_any_input_delivery() {
    let (mut state, thread_id, run_id) = started_thread();
    let request_id = add_user_input(&mut state, &thread_id, &run_id);
    let mut answers = Answers::new();
    answers.insert(
        "choice".to_owned(),
        Answer {
            choices: vec![9],
            text: None,
        },
    );
    assert_eq!(
        Orchestrator::decide(
            &state,
            &OrchestrationCommand::UserInputResolve {
                command_id: CommandId::new(),
                thread_id,
                request_id,
                answers: Some(answers),
            },
            now(),
        ),
        Err(CommandRejection::InvalidUserInput)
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

#[test]
fn queued_runs_do_not_block_a_provider_switch_while_the_queue_is_paused() {
    let (mut state, thread_id, target_run_id, _) = running_thread_with_followup();
    state
        .runs
        .iter_mut()
        .find(|run| run.id == target_run_id)
        .unwrap()
        .status = RunStatus::Completed;
    state.thread.as_mut().unwrap().queue_paused = true;
    let switch = thread_update_command(
        thread_id,
        Some(ModelSelection {
            provider_instance_id: "codex".to_owned(),
            model: None,
            options: Default::default(),
        }),
        None,
    );
    let decision = Orchestrator::decide(&state, &switch, now()).unwrap();
    assert!(decision.effects.iter().any(|effect| matches!(
        effect,
        EffectIntent::CloseProviderSession { provider_instance_id, .. }
            if provider_instance_id == "replay"
    )));
}

#[test]
fn queued_steering_rejects_a_running_turn_other_than_its_target() {
    let (state, thread_id, _, followup_run_id) = running_thread_with_followup();
    assert_eq!(
        Orchestrator::decide(
            &state,
            &OrchestrationCommand::ProviderSteerStarted {
                command_id: CommandId::new(),
                thread_id,
                run_id: followup_run_id,
                target_run_id: meridian_core::ids::RunId::new(),
            },
            now(),
        ),
        Err(CommandRejection::RunNotSteerable)
    );
}

#[test]
fn closing_input_with_sending_status_is_a_noop_while_delivery_is_in_flight() {
    let (mut state, thread_id, run_id) = started_thread();
    let request_id = add_user_input(&mut state, &thread_id, &run_id);
    let resolve = Orchestrator::decide(
        &state,
        &OrchestrationCommand::UserInputResolve {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            request_id: request_id.clone(),
            answers: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &resolve);
    let decision = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderUserInputClosed {
            command_id: CommandId::new(),
            thread_id,
            request_id,
            status: InputStatus::Sending,
        },
        now(),
    )
    .unwrap();
    assert!(decision.events.is_empty());
    assert_eq!(
        state.runtime_requests[0].input_status,
        Some(InputStatus::Sending)
    );
    assert!(state.runtime_requests[0].resolved_at.is_some());
}

#[test]
fn completed_non_user_turns_do_not_schedule_title_generation() {
    let (mut state, thread_id, original_run_id) = started_thread();
    state
        .runs
        .iter_mut()
        .find(|run| run.id == original_run_id)
        .unwrap()
        .status = RunStatus::Completed;
    let mut system_run = state.runs[0].clone();
    system_run.id = meridian_core::ids::RunId::new();
    system_run.ordinal = 2;
    system_run.status = RunStatus::Running;
    system_run.trigger_message_id = None;
    let system_run_id = system_run.id.clone();
    state.runs.push(system_run);
    state.thread.as_mut().unwrap().title_state.origin =
        meridian_core::domain::ThreadTitleOrigin::Automatic;
    state
        .thread
        .as_mut()
        .unwrap()
        .title_state
        .scheduled_revision = 0;
    state
        .thread
        .as_mut()
        .unwrap()
        .title_state
        .generated_revision = 0;

    let finish = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id,
            run_id: system_run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        },
        now(),
    )
    .unwrap();
    assert!(
        !finish
            .effects
            .iter()
            .any(|effect| matches!(effect, EffectIntent::GenerateThreadTitle { .. }))
    );
}

#[test]
fn terminal_finish_settles_streaming_output_only_for_the_finished_run() {
    let (mut state, thread_id, run_id) = started_thread();
    let started = start_turn(&state, &thread_id);
    apply(&mut state, &started);
    let target_item_id = meridian_core::ids::TurnItemId::new();
    tool_update(
        &mut state,
        &thread_id,
        &run_id,
        &target_item_id,
        meridian_core::domain::TurnItemKind::ToolCall,
        "build",
        false,
    );
    let other_run_id = meridian_core::ids::RunId::new();

    let mut target_message = state.messages[0].clone();
    target_message.id = MessageId::new();
    target_message.run_id = Some(run_id.clone());
    target_message.status = meridian_core::domain::MessageStatus::Streaming;
    let target_message_id = target_message.id.clone();
    state.messages.push(target_message);
    let mut other_message = state.messages[0].clone();
    other_message.id = MessageId::new();
    other_message.run_id = Some(other_run_id.clone());
    other_message.status = meridian_core::domain::MessageStatus::Streaming;
    let other_message_id = other_message.id.clone();
    state.messages.push(other_message);

    let mut other_item = state
        .turn_items
        .iter()
        .find(|item| item.id == target_item_id)
        .unwrap()
        .clone();
    other_item.id = meridian_core::ids::TurnItemId::new();
    other_item.run_id = Some(other_run_id);
    other_item.status = meridian_core::domain::TurnItemStatus::Streaming;
    let other_item_id = other_item.id.clone();
    state.turn_items.push(other_item);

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

    let message_status = |id| {
        state
            .messages
            .iter()
            .find(|message| message.id == id)
            .unwrap()
            .status
            .clone()
    };
    assert_eq!(
        message_status(target_message_id),
        meridian_core::domain::MessageStatus::Completed
    );
    assert_eq!(
        message_status(other_message_id),
        meridian_core::domain::MessageStatus::Streaming
    );
    let item_status = |id| {
        state
            .turn_items
            .iter()
            .find(|item| item.id == id)
            .unwrap()
            .status
            .clone()
    };
    assert_eq!(
        item_status(target_item_id),
        meridian_core::domain::TurnItemStatus::Completed
    );
    assert_eq!(
        item_status(other_item_id),
        meridian_core::domain::TurnItemStatus::Streaming
    );
}

#[test]
fn terminal_finish_cancels_open_requests_only_for_the_finished_run() {
    let (mut state, thread_id, run_id) = started_thread();
    let target_request = add_user_input(&mut state, &thread_id, &run_id);
    let other_run_id = meridian_core::ids::RunId::new();
    let mut other_request = state
        .runtime_requests
        .iter()
        .find(|request| request.id == target_request)
        .unwrap()
        .clone();
    other_request.id = RuntimeRequestId::new();
    other_request.run_id = Some(other_run_id);
    let other_request_id = other_request.id.clone();
    state.runtime_requests.push(other_request);

    let finish = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            status: TerminalRunStatus::Failed,
            error: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &finish);

    let request = |id: &RuntimeRequestId| {
        state
            .runtime_requests
            .iter()
            .find(|request| request.id == *id)
            .unwrap()
    };
    assert_eq!(
        request(&target_request).input_status,
        Some(InputStatus::Closed)
    );
    assert_eq!(request(&other_request_id).input_status, None);
    assert!(request(&other_request_id).resolved_at.is_none());
}
