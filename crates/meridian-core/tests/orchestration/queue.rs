use super::{apply, now, started_thread};
use meridian_core::domain::{RunStatus, ThreadState};
use meridian_core::ids::{CommandId, MessageId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, OrchestrationCommand, Orchestrator,
};

pub(super) fn edit(
    thread_id: &ThreadId,
    run_id: &meridian_core::ids::RunId,
    text: &str,
) -> OrchestrationCommand {
    OrchestrationCommand::RunEditQueued {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: run_id.clone(),
        text: text.to_owned(),
    }
}

#[test]
fn queued_follow_ups_can_be_edited_until_a_worker_claims_them() {
    let (mut state, thread_id, run_id) = started_thread();
    let later = now() + chrono::TimeDelta::seconds(5);

    let decision =
        Orchestrator::decide(&state, &edit(&thread_id, &run_id, "go faster"), later).unwrap();
    assert!(decision.effects.is_empty(), "editing never starts work");
    apply(&mut state, &decision);
    let message = &state.messages[0];
    assert_eq!(message.text, "go faster");
    assert_eq!(message.updated_at, later);
    assert_eq!(message.created_at, now());
    let item = &state.turn_items[0];
    assert_eq!(item.text.as_deref(), Some("go faster"));
    assert_eq!(item.ordinal, 1, "the prompt keeps its place");
    assert_eq!(state.runs[0].status, RunStatus::Queued);

    let unchanged =
        Orchestrator::decide(&state, &edit(&thread_id, &run_id, "go faster"), later).unwrap();
    assert_eq!(unchanged, CommandDecision::default());
    assert_eq!(
        Orchestrator::decide(&state, &edit(&thread_id, &run_id, "  \n"), later),
        Err(CommandRejection::EmptyMessage)
    );
    assert_eq!(
        Orchestrator::decide(&state, &edit(&ThreadId::new(), &run_id, "elsewhere"), later),
        Err(CommandRejection::ThreadMissing)
    );
    assert_eq!(
        Orchestrator::decide(
            &state,
            &edit(&thread_id, &meridian_core::ids::RunId::new(), "missing"),
            later
        ),
        Err(CommandRejection::RunMissing)
    );

    let preparing = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderTurnPreparing {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        },
        later,
    )
    .unwrap();
    apply(&mut state, &preparing);
    assert_eq!(
        Orchestrator::decide(&state, &edit(&thread_id, &run_id, "too late"), later),
        Err(CommandRejection::RunNotQueued)
    );
    assert_eq!(state.messages[0].text, "go faster");
}

#[test]
fn queued_edits_respect_steering_cancellation_and_attachments() {
    use meridian_core::domain::Attachment;

    let (mut state, thread_id, active) = started_thread();
    for command in [
        OrchestrationCommand::ProviderTurnPreparing {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: active.clone(),
        },
        OrchestrationCommand::ProviderTurnStarted {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: active.clone(),
        },
    ] {
        let decision = Orchestrator::decide(&state, &command, now()).unwrap();
        apply(&mut state, &decision);
    }
    let attachment = Attachment {
        name: "notes.txt".to_owned(),
        media_type: "text/plain".to_owned(),
        size: 5,
        sha256: "0".repeat(64),
    };
    let queue = |text: &str, attachments: Vec<Attachment>, state: &mut ThreadState| {
        let decision = Orchestrator::decide(
            state,
            &OrchestrationCommand::MessageDispatch {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                message_id: MessageId::new(),
                text: text.to_owned(),
                attachments,
                output_schema: None,
            },
            now(),
        )
        .unwrap();
        apply(state, &decision);
        state.runs.last().unwrap().id.clone()
    };
    let with_file = queue("see the notes", vec![attachment], &mut state);
    let steered = queue("steer me", vec![], &mut state);
    let cancelled = queue("drop me", vec![], &mut state);

    let cleared = Orchestrator::decide(&state, &edit(&thread_id, &with_file, ""), now()).unwrap();
    apply(&mut state, &cleared);
    let message = state
        .messages
        .iter()
        .find(|message| message.run_id.as_ref() == Some(&with_file))
        .unwrap();
    assert_eq!(message.text, "");
    assert_eq!(message.attachments.len(), 1, "attachments survive edits");

    let steering = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderSteerStarted {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: steered.clone(),
            target_run_id: active.clone(),
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &steering);
    assert_eq!(
        Orchestrator::decide(&state, &edit(&thread_id, &steered, "changed"), now()),
        Err(CommandRejection::SteerInFlight)
    );

    let cancel = Orchestrator::decide(
        &state,
        &OrchestrationCommand::RunCancelQueued {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: cancelled.clone(),
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &cancel);
    assert_eq!(
        Orchestrator::decide(&state, &edit(&thread_id, &cancelled, "changed"), now()),
        Err(CommandRejection::RunAlreadyTerminal)
    );
}

#[test]
fn resuming_a_paused_queue_says_so_once() {
    let (mut state, thread_id, _) = started_thread();
    state.thread.as_mut().unwrap().queue_paused = true;
    let resume = OrchestrationCommand::QueueResume {
        command_id: CommandId::new(),
        thread_id,
    };
    let resumed = Orchestrator::decide(&state, &resume, now()).unwrap();
    assert_eq!(resumed.events.len(), 1);
    apply(&mut state, &resumed);
    assert!(!state.thread.as_ref().unwrap().queue_paused);
    let again = Orchestrator::decide(&state, &resume, now()).unwrap();
    assert_eq!(again, CommandDecision::default());
}
