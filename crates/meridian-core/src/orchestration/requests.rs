use super::decision::{CommandDecision, CommandRejection};
use super::events::{DomainEvent, DomainEventKind, EffectIntent};
use crate::domain::{PermissionDecision, ProviderRequestKind, RuntimeRequest, ThreadState};
use crate::ids::{RunId, RuntimeRequestId, ThreadId};
use crate::user_input::{Answers, InputStatus};
use chrono::{DateTime, Utc};

fn input_request<'a>(
    state: &'a ThreadState,
    thread_id: &ThreadId,
    request_id: &RuntimeRequestId,
) -> Result<&'a RuntimeRequest, CommandRejection> {
    state
        .runtime_requests
        .iter()
        .find(|request| {
            request.id == *request_id
                && request.thread_id == *thread_id
                && request.kind == ProviderRequestKind::UserInput
        })
        .ok_or(CommandRejection::RuntimeRequestMissing)
}

fn input_event(request: RuntimeRequest, now: DateTime<Utc>) -> DomainEvent {
    DomainEvent::new(
        request.thread_id.clone(),
        request.run_id.clone(),
        now,
        DomainEventKind::RuntimeRequestUpdated { request },
    )
}

pub(super) fn cancel_open_requests(
    state: &ThreadState,
    run_id: &RunId,
    now: DateTime<Utc>,
    decision: &mut CommandDecision,
) {
    for request in state.runtime_requests.iter().filter(|request| {
        request.run_id.as_ref() == Some(run_id)
            && (request.resolved_at.is_none() || request.input_status == Some(InputStatus::Sending))
    }) {
        let mut request = request.clone();
        request.resolved_at.get_or_insert(now);
        if request.kind == ProviderRequestKind::UserInput {
            request.input_status = Some(if request.input_status == Some(InputStatus::Sending) {
                InputStatus::Unconfirmed
            } else {
                InputStatus::Closed
            });
        } else {
            request.decision = Some(PermissionDecision::Cancel);
        }
        decision.events.push(input_event(request, now));
    }
}

pub(super) fn resolve_permission(
    state: &ThreadState,
    thread_id: &ThreadId,
    request_id: &RuntimeRequestId,
    decision: &PermissionDecision,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let request = state
        .runtime_requests
        .iter()
        .find(|request| {
            request.id == *request_id
                && request.thread_id == *thread_id
                && request.resolved_at.is_none()
                && request.kind != ProviderRequestKind::UserInput
        })
        .ok_or(CommandRejection::RuntimeRequestMissing)?;
    let mut request = request.clone();
    request.resolved_at = Some(now);
    request.decision = Some(decision.clone());
    let run_id = request.run_id.clone();
    Ok(CommandDecision {
        events: vec![DomainEvent::new(
            thread_id.clone(),
            run_id,
            now,
            DomainEventKind::RuntimeRequestUpdated { request },
        )],
        ..CommandDecision::default()
    })
}

pub(super) fn resolve_user_input(
    state: &ThreadState,
    thread_id: &ThreadId,
    request_id: &RuntimeRequestId,
    answers: Option<&Answers>,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let mut request = input_request(state, thread_id, request_id)?.clone();
    if request.resolved_at.is_some() {
        return Err(CommandRejection::RuntimeRequestMissing);
    }
    let form = request
        .question_form()
        .ok_or(CommandRejection::InvalidUserInput)?;
    if answers.is_some_and(|answers| !form.accepts(answers)) {
        return Err(CommandRejection::InvalidUserInput);
    }
    let run_id = request.run_id.clone().ok_or(CommandRejection::RunMissing)?;
    request.resolved_at = Some(now);
    request.input_status = Some(InputStatus::Sending);
    Ok(CommandDecision {
        events: vec![input_event(request, now)],
        effects: vec![EffectIntent::DeliverUserInput {
            thread_id: thread_id.clone(),
            run_id,
            request_id: request_id.clone(),
        }],
        ..CommandDecision::default()
    })
}

pub(super) fn close_user_input(
    state: &ThreadState,
    thread_id: &ThreadId,
    request_id: &RuntimeRequestId,
    status: InputStatus,
    now: DateTime<Utc>,
) -> Result<CommandDecision, CommandRejection> {
    let mut request = input_request(state, thread_id, request_id)?.clone();
    let status = match (request.input_status, status) {
        (None, InputStatus::Closed) => InputStatus::Closed,
        (Some(InputStatus::Sending), InputStatus::Closed) => InputStatus::Unconfirmed,
        (Some(InputStatus::Sending), status) if status != InputStatus::Sending => status,
        _ => return Ok(CommandDecision::default()),
    };
    request.resolved_at.get_or_insert(now);
    request.input_status = Some(status);
    Ok(CommandDecision {
        events: vec![input_event(request, now)],
        ..CommandDecision::default()
    })
}
