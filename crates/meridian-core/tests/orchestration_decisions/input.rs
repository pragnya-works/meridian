use super::{apply, now, started_thread};
use meridian_core::domain::{PermissionDecision, ProviderRequestKind, ThreadState};
use meridian_core::ids::{CommandId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{
    CommandRejection, EffectIntent, OrchestrationCommand, Orchestrator,
};
use meridian_core::user_input::{Answer, AnswerText, Answers, InputStatus};

pub(super) fn question_payload() -> serde_json::Value {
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

pub(super) fn add_user_input(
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
