use chrono::{TimeZone, Utc};
use meridian_core::domain::{Attachment, ContextUsage, Message, Thread, ThreadState};
use meridian_core::domain::{InteractionMode, MessageRole, ModelSelection, RunStatus, RuntimeMode};
use meridian_core::ids::{CommandId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, DomainEvent, DomainEventKind, EffectIntent, MessageInput,
    OrchestrationCommand, Orchestrator, TerminalRunStatus,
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
        worktree_isolation: false,
        initial_message,
    }
}

fn apply(state: &mut ThreadState, decision: &CommandDecision) {
    for event in &decision.events {
        state.apply(event);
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
                stream_timing: None,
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
                parent_item_id: None,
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
            stream_timing: None,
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
                parent_item_id: None,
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

fn created(initial: Option<&str>) -> (ThreadId, ThreadState) {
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

#[test]
fn threads_with_active_runs_cannot_be_archived() {
    let (thread_id, state) = created(Some("busy"));
    let archive = OrchestrationCommand::ThreadArchive {
        command_id: CommandId::new(),
        thread_id,
        archived: true,
    };
    assert_eq!(
        Orchestrator::decide(&state, &archive, now()),
        Err(CommandRejection::ThreadBusy)
    );
}

fn archived(thread_id: &ThreadId, mut state: ThreadState) -> ThreadState {
    let decision = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            archived: true,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &decision);
    state
}

fn delete(
    thread_id: &ThreadId,
    archived_before: Option<chrono::DateTime<Utc>>,
) -> OrchestrationCommand {
    OrchestrationCommand::ThreadDelete {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        archived_before,
    }
}

#[test]
fn only_archived_idle_threads_can_be_deleted_and_deletion_clears_the_state() {
    let thread_id = ThreadId::new();
    let photo = MessageId::new();
    let mut state = ThreadState::default();
    let mut create = create_command(
        thread_id.clone(),
        Some(MessageInput {
            message_id: photo.clone(),
            text: "look".to_owned(),
            attachments: vec![Attachment {
                name: "shot.png".to_owned(),
                media_type: "image/png".to_owned(),
                size: 3,
                sha256: "abc".to_owned(),
            }],
            output_schema: None,
        }),
    );
    if let OrchestrationCommand::ThreadCreate { worktree_path, .. } = &mut create {
        *worktree_path = Some("/data/worktrees/thread".to_owned());
    }
    let decision = Orchestrator::decide(&state, &create, now()).unwrap();
    apply(&mut state, &decision);
    assert_eq!(
        Orchestrator::decide(&state, &delete(&thread_id, None), now()),
        Err(CommandRejection::ThreadNotArchived)
    );

    // The queued turn keeps the thread busy, so it cannot be archived yet.
    let run_id = state.runs[0].id.clone();
    let cancel = OrchestrationCommand::RunCancelQueued {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id,
    };
    let decision = Orchestrator::decide(&state, &cancel, now()).unwrap();
    apply(&mut state, &decision);
    let mut state = archived(&thread_id, state);
    let project_id = state.thread.as_ref().unwrap().project_id.clone();

    let decision = Orchestrator::decide(&state, &delete(&thread_id, None), now()).unwrap();
    assert!(matches!(
        decision.events[..],
        [DomainEvent {
            kind: DomainEventKind::ThreadDeleted,
            ..
        }]
    ));
    assert_eq!(
        decision.effects,
        vec![EffectIntent::DeleteThreadFiles {
            thread_id: thread_id.clone(),
            project_id,
            worktree_path: Some("/data/worktrees/thread".to_owned()),
            attachment_message_ids: vec![photo],
        }]
    );
    let wire = serde_json::to_string(&decision.events[0]).unwrap();
    assert!(wire.contains(r#""type":"thread_deleted""#), "{wire}");
    assert_eq!(
        serde_json::from_str::<DomainEvent>(&wire).unwrap(),
        decision.events[0]
    );

    apply(&mut state, &decision);
    assert_eq!(state, ThreadState::default());
    assert_eq!(
        Orchestrator::decide(&state, &delete(&thread_id, None), now()),
        Err(CommandRejection::ThreadMissing)
    );
}

#[test]
fn retention_deletes_keep_threads_archived_after_the_cutoff_or_unarchived() {
    let (thread_id, state) = created(None);
    let before = now() - chrono::TimeDelta::seconds(1);
    let no_op = |state: &ThreadState, cutoff| {
        let decision = Orchestrator::decide(state, &delete(&thread_id, Some(cutoff)), now());
        decision.unwrap() == CommandDecision::default()
    };
    assert!(no_op(&state, now()), "never archived");

    let state = archived(&thread_id, state);
    let archived_at = state.thread.as_ref().unwrap().archived_at.unwrap();
    assert_eq!(
        state.thread.as_ref().unwrap().deletes_at(),
        Some(archived_at + Thread::ARCHIVE_RETENTION)
    );
    assert!(no_op(&state, before), "archived after the cutoff");
    let decision = Orchestrator::decide(&state, &delete(&thread_id, Some(now())), now()).unwrap();
    assert!(matches!(
        decision.events[..],
        [DomainEvent {
            kind: DomainEventKind::ThreadDeleted,
            ..
        }]
    ));
}

fn edit(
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

    // Even if a job was already in flight, a rename committed before its
    // result wins inside the serialized command decision.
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
        // Rows saved before provenance existed deserialize as Legacy.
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
