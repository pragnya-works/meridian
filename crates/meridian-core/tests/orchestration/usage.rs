use super::{apply, create_command, now, selection};
use meridian_core::domain::{ContextUsage, ModelSelection, ThreadState};
use meridian_core::ids::{CommandId, MessageId, ThreadId};
use meridian_core::orchestration::{
    CommandRejection, MessageInput, OrchestrationCommand, Orchestrator, TerminalRunStatus,
};

fn usage_report(
    state: &ThreadState,
    provider: &str,
    used: u64,
    window: Option<u64>,
) -> OrchestrationCommand {
    OrchestrationCommand::ProviderContextUsage {
        command_id: CommandId::new(),
        thread_id: state.thread.as_ref().unwrap().id.clone(),
        run_id: state.runs[0].id.clone(),
        provider_instance_id: provider.to_owned(),
        usage: ContextUsage::new(used, window),
    }
}

fn thread_with_run() -> ThreadState {
    let mut state = ThreadState::default();
    let create = Orchestrator::decide(
        &state,
        &create_command(
            ThreadId::new(),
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
    state
}

#[test]
fn context_usage_replaces_the_last_report_without_reordering_the_thread() {
    let mut state = thread_with_run();
    let created_at = state.thread.as_ref().unwrap().updated_at;
    let later = now() + chrono::Duration::minutes(5);

    let first = Orchestrator::decide(
        &state,
        &usage_report(&state, "replay", 106_000, Some(250_000)),
        later,
    )
    .unwrap();
    assert_eq!(first.events.len(), 1);
    assert!(first.effects.is_empty());
    apply(&mut state, &first);
    let thread = state.thread.as_ref().unwrap();
    assert_eq!(
        thread.context_usage,
        Some(ContextUsage::new(106_000, Some(250_000)))
    );
    assert_eq!(thread.updated_at, created_at, "usage is not activity");

    let repeat = Orchestrator::decide(
        &state,
        &usage_report(&state, "replay", 106_000, Some(250_000)),
        later,
    )
    .unwrap();
    assert!(
        repeat.events.is_empty(),
        "an unchanged report commits nothing"
    );

    let compacted = Orchestrator::decide(
        &state,
        &usage_report(&state, "replay", 12_000, Some(250_000)),
        later,
    )
    .unwrap();
    apply(&mut state, &compacted);
    assert_eq!(
        state.thread.as_ref().unwrap().context_usage,
        Some(ContextUsage::new(12_000, Some(250_000))),
        "usage can shrink after the provider compacts"
    );
}

#[test]
fn context_usage_is_accepted_after_the_turn_ends_but_not_for_unknown_runs() {
    let mut state = thread_with_run();
    let thread_id = state.thread.as_ref().unwrap().id.clone();
    let run_id = state.runs[0].id.clone();
    for command in [
        OrchestrationCommand::ProviderTurnStarted {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        },
        OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            status: TerminalRunStatus::Completed,
            error: None,
        },
    ] {
        let decision = Orchestrator::decide(&state, &command, now()).unwrap();
        apply(&mut state, &decision);
    }
    let late =
        Orchestrator::decide(&state, &usage_report(&state, "replay", 5, None), now()).unwrap();
    apply(&mut state, &late);
    assert_eq!(
        state.thread.as_ref().unwrap().context_usage,
        Some(ContextUsage::new(5, None))
    );

    let unknown = OrchestrationCommand::ProviderContextUsage {
        command_id: CommandId::new(),
        thread_id,
        run_id: meridian_core::ids::RunId::new(),
        provider_instance_id: "replay".to_owned(),
        usage: ContextUsage::new(1, None),
    };
    assert_eq!(
        Orchestrator::decide(&state, &unknown, now()),
        Err(CommandRejection::RunMissing)
    );
}

#[test]
fn switching_provider_clears_context_usage_and_ignores_the_old_providers_reports() {
    let mut state = thread_with_run();
    let thread_id = state.thread.as_ref().unwrap().id.clone();
    let run_id = state.runs[0].id.clone();
    let reported = Orchestrator::decide(
        &state,
        &usage_report(&state, "replay", 90_000, Some(200_000)),
        now(),
    )
    .unwrap();
    apply(&mut state, &reported);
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

    let same_provider = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ThreadUpdate {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            title: None,
            model_selection: Some(ModelSelection {
                model: Some("replay-large".to_owned()),
                ..selection()
            }),
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: None,
            branch: None,
            worktree_path: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &same_provider);
    assert!(
        state.thread.as_ref().unwrap().context_usage.is_some(),
        "another model on the same provider keeps the conversation"
    );

    let switched = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ThreadUpdate {
            command_id: CommandId::new(),
            thread_id,
            title: None,
            model_selection: Some(ModelSelection {
                provider_instance_id: "other".to_owned(),
                model: None,
                options: Default::default(),
            }),
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: None,
            branch: None,
            worktree_path: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &switched);
    assert_eq!(state.thread.as_ref().unwrap().context_usage, None);

    let stale = Orchestrator::decide(
        &state,
        &usage_report(&state, "replay", 95_000, Some(200_000)),
        now(),
    )
    .unwrap();
    assert!(
        stale.events.is_empty(),
        "a late report from the old provider"
    );
}
