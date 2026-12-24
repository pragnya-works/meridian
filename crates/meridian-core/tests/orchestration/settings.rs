use super::{apply, create_command, now, selection};
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode, ThreadState};
use meridian_core::ids::{CommandId, MessageId, ThreadId};
use meridian_core::orchestration::{
    CommandRejection, EffectIntent, MessageInput, OrchestrationCommand, Orchestrator,
    TerminalRunStatus,
};

fn update(thread_id: &ThreadId) -> OrchestrationCommand {
    OrchestrationCommand::ThreadUpdate {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        title: None,
        model_selection: None,
        runtime_mode: None,
        interaction_mode: None,
        worktree_isolation: None,
        branch: None,
        worktree_path: None,
    }
}

fn with_update(
    command: OrchestrationCommand,
    edit: impl FnOnce(
        &mut Option<String>,
        &mut Option<ModelSelection>,
        &mut Option<RuntimeMode>,
        &mut Option<InteractionMode>,
    ),
) -> OrchestrationCommand {
    let OrchestrationCommand::ThreadUpdate {
        command_id,
        thread_id,
        mut title,
        mut model_selection,
        mut runtime_mode,
        mut interaction_mode,
        ..
    } = command
    else {
        unreachable!()
    };
    edit(
        &mut title,
        &mut model_selection,
        &mut runtime_mode,
        &mut interaction_mode,
    );
    OrchestrationCommand::ThreadUpdate {
        command_id,
        thread_id,
        title,
        model_selection,
        runtime_mode,
        interaction_mode,
        worktree_isolation: None,
        branch: None,
        worktree_path: None,
    }
}

pub(super) fn created(initial: Option<&str>) -> (ThreadId, ThreadState) {
    let thread_id = ThreadId::new();
    let mut state = ThreadState::default();
    let input = initial.map(|text| MessageInput {
        message_id: MessageId::new(),
        text: text.to_owned(),
        attachments: vec![],
        output_schema: None,
    });
    let decision =
        Orchestrator::decide(&state, &create_command(thread_id.clone(), input), now()).unwrap();
    apply(&mut state, &decision);
    (thread_id, state)
}

#[test]
fn thread_update_changes_only_the_given_settings() {
    let (thread_id, mut state) = created(None);
    let command = with_update(update(&thread_id), |title, _, runtime, interaction| {
        *title = Some("  Renamed  ".to_owned());
        *runtime = Some(RuntimeMode::ApprovalRequired);
        *interaction = Some(InteractionMode::Plan);
    });
    let decision = Orchestrator::decide(&state, &command, now()).unwrap();
    assert!(decision.effects.is_empty());
    apply(&mut state, &decision);
    let thread = state.thread.as_ref().unwrap();
    assert_eq!(thread.title, "Renamed");
    assert_eq!(thread.runtime_mode, RuntimeMode::ApprovalRequired);
    assert_eq!(thread.interaction_mode, InteractionMode::Plan);
    assert_eq!(thread.model_selection, selection());

    let same = Orchestrator::decide(&state, &update(&thread_id), now()).unwrap();
    assert!(same.events.is_empty() && same.effects.is_empty());

    let empty = with_update(update(&thread_id), |title, _, _, _| {
        *title = Some("   ".to_owned());
    });
    assert_eq!(
        Orchestrator::decide(&state, &empty, now()),
        Err(CommandRejection::EmptyTitle)
    );
}

#[test]
fn model_changes_apply_mid_run_but_provider_switches_wait_and_release_the_old_session() {
    let (thread_id, mut state) = created(Some("work"));
    let model_only = with_update(update(&thread_id), |_, selection_field, _, _| {
        *selection_field = Some(ModelSelection {
            model: Some("replay-large".to_owned()),
            ..selection()
        });
    });
    let decision = Orchestrator::decide(&state, &model_only, now()).unwrap();
    assert!(decision.effects.is_empty());
    apply(&mut state, &decision);

    let switch = with_update(update(&thread_id), |_, selection_field, _, _| {
        *selection_field = Some(ModelSelection {
            provider_instance_id: "codex".to_owned(),
            model: None,
            options: Default::default(),
        });
    });
    assert_eq!(
        Orchestrator::decide(&state, &switch, now()),
        Err(CommandRejection::ThreadBusy)
    );

    let run_id = state.runs[0].id.clone();
    let finished = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &finished);
    let decision = Orchestrator::decide(&state, &switch, now()).unwrap();
    assert_eq!(
        decision.effects,
        vec![EffectIntent::CloseProviderSession {
            thread_id,
            provider_instance_id: "replay".to_owned(),
        }]
    );
}

#[test]
fn archived_threads_refuse_messages_until_unarchived() {
    let (thread_id, mut state) = created(None);
    let archive = |archived| OrchestrationCommand::ThreadArchive {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        archived,
    };
    let decision = Orchestrator::decide(&state, &archive(true), now()).unwrap();
    assert!(matches!(
        decision.effects[..],
        [EffectIntent::CloseProviderSession { .. }]
    ));
    apply(&mut state, &decision);
    assert!(state.thread.as_ref().unwrap().archived_at.is_some());
    assert!(
        Orchestrator::decide(&state, &archive(true), now())
            .unwrap()
            .events
            .is_empty()
    );

    let message = OrchestrationCommand::MessageDispatch {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: "hello".to_owned(),
        attachments: vec![],
        output_schema: None,
    };
    assert_eq!(
        Orchestrator::decide(&state, &message, now()),
        Err(CommandRejection::ThreadArchived)
    );
    let decision = Orchestrator::decide(&state, &archive(false), now()).unwrap();
    apply(&mut state, &decision);
    assert!(Orchestrator::decide(&state, &message, now()).is_ok());
}
