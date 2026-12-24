use super::input::{add_user_input, question_payload};
use super::steering::running_thread_with_followup;
use super::{apply, now, start_turn, started_thread, tool_update};
use meridian_core::domain::{PermissionDecision, ProviderRequestKind, RunStatus};
use meridian_core::ids::{CommandId, MessageId, RuntimeRequestId};
use meridian_core::orchestration::{
    CommandRejection, DomainEventKind, EffectIntent, OrchestrationCommand, Orchestrator,
    TerminalRunStatus,
};
use meridian_core::user_input::InputStatus;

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
