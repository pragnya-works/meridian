use super::{apply, create_command, now};
use meridian_core::domain::ThreadState;
use meridian_core::ids::{CommandId, MessageId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, EffectIntent, MessageInput, OrchestrationCommand, Orchestrator,
    TerminalRunStatus,
};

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

#[test]
fn automatic_placeholders_schedule_one_isolated_title_job_when_the_first_turn_starts() {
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
    assert_eq!(
        state.thread.as_ref().unwrap().title_state.origin,
        meridian_core::domain::ThreadTitleOrigin::Automatic
    );
    let created_at = state.thread.as_ref().unwrap().updated_at;

    let started = start_turn(&state, &thread_id);
    assert!(started.effects.iter().any(|effect| matches!(
        effect,
        EffectIntent::GenerateThreadTitle { revision: 1, .. }
    )));
    apply(&mut state, &started);
    let thread = state.thread.as_ref().unwrap();
    assert_eq!(thread.title_state.scheduled_revision, 1);
    assert_eq!(thread.updated_at, created_at);

    let finish = finish_turn(&state, &thread_id);
    assert!(
        !finish
            .effects
            .iter()
            .any(|effect| matches!(effect, EffectIntent::GenerateThreadTitle { .. })),
        "settling the turn must not duplicate the in-flight title job"
    );
}

#[test]
fn custom_and_manual_titles_are_never_overwritten_by_generation() {
    let thread_id = ThreadId::new();
    let mut state = ThreadState::default();
    let create = Orchestrator::decide(
        &state,
        &create_command(
            thread_id.clone(),
            Some(MessageInput {
                message_id: MessageId::new(),
                text: "Investigate the OAuth callback regression".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        ),
        now(),
    )
    .unwrap();
    apply(&mut state, &create);
    assert_eq!(
        state.thread.as_ref().unwrap().title_state.origin,
        meridian_core::domain::ThreadTitleOrigin::Manual
    );
    let started = start_turn(&state, &thread_id);
    assert!(
        !started
            .effects
            .iter()
            .any(|effect| matches!(effect, EffectIntent::GenerateThreadTitle { .. }))
    );
    apply(&mut state, &started);
    let finish = finish_turn(&state, &thread_id);
    assert!(
        !finish
            .effects
            .iter()
            .any(|effect| matches!(effect, EffectIntent::GenerateThreadTitle { .. }))
    );

    let mut state = ThreadState::default();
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
    let create = Orchestrator::decide(&state, &command, now()).unwrap();
    apply(&mut state, &create);
    let finish = finish_turn(&state, &thread_id);
    apply(&mut state, &finish);
    let rename = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ThreadUpdate {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            title: Some("OAuth production incident".to_owned()),
            model_selection: None,
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: None,
            branch: None,
            worktree_path: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &rename);
    let generated = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ThreadTitleGenerated {
            command_id: CommandId::new(),
            thread_id,
            revision: 1,
            title: "OAuth callback fix".to_owned(),
        },
        now(),
    )
    .unwrap();
    assert!(generated.events.is_empty());
    assert_eq!(
        state.thread.as_ref().unwrap().title,
        "OAuth production incident"
    );
}

#[test]
fn generated_titles_are_sanitized_stale_checked_and_not_activity() {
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
    let finish = finish_turn(&state, &thread_id);
    apply(&mut state, &finish);
    let updated_at = state.thread.as_ref().unwrap().updated_at;

    let generated = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ThreadTitleGenerated {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            revision: 1,
            title: "\"Title: Fix OAuth callback regression.\"\nignored".to_owned(),
        },
        now(),
    )
    .unwrap();
    assert_eq!(generated.events.len(), 1);
    apply(&mut state, &generated);
    let thread = state.thread.as_ref().unwrap();
    assert_eq!(thread.title, "Fix OAuth callback regression");
    assert_eq!(thread.title_state.generated_revision, 1);
    assert_eq!(thread.updated_at, updated_at);

    for (revision, title) in [(1, "Duplicate older job"), (2, "Unscheduled newer job")] {
        let stale = Orchestrator::decide(
            &state,
            &OrchestrationCommand::ThreadTitleGenerated {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                revision,
                title: title.to_owned(),
            },
            now(),
        )
        .unwrap();
        assert!(stale.events.is_empty());
    }
    assert_eq!(
        state.thread.as_ref().unwrap().title,
        "Fix OAuth callback regression"
    );
}

#[test]
fn legacy_titles_only_generate_while_they_are_known_placeholders() {
    for (title, should_generate) in [
        ("Investigate the OAuth callback regression", true),
        ("Production incident follow-up", false),
    ] {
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
        let OrchestrationCommand::ThreadCreate { title: created, .. } = &mut command else {
            unreachable!()
        };
        *created = title.to_owned();
        let mut state = ThreadState::default();
        let create = Orchestrator::decide(&state, &command, now()).unwrap();
        apply(&mut state, &create);
        state.thread.as_mut().unwrap().title_state.origin =
            meridian_core::domain::ThreadTitleOrigin::Legacy;
        let finish = finish_turn(&state, &thread_id);
        assert_eq!(
            finish
                .effects
                .iter()
                .any(|effect| { matches!(effect, EffectIntent::GenerateThreadTitle { .. }) }),
            should_generate
        );
    }
}
