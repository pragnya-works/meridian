use super::{apply, now, start_turn, started_thread, thread_update_command};
use meridian_core::domain::{ModelSelection, RunStatus, ThreadState};
use meridian_core::ids::{CommandId, MessageId, ThreadId};
use meridian_core::orchestration::{
    CommandRejection, EffectIntent, OrchestrationCommand, Orchestrator, SteerOutcome,
};

pub(super) fn running_thread_with_followup() -> (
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
