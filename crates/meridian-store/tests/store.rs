use chrono::{TimeZone, Utc};
use meridian_core::domain::{
    InteractionMode, MessageRole, ModelSelection, Project, RunStatus, RuntimeMode, ThreadState,
};
use meridian_core::git::{GitAction, GitOperationResult, GitOperationStatus, GitOutcome};
use meridian_core::ids::{CommandId, GitOperationId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, DomainEventKind, EffectIntent, MessageInput, OrchestrationCommand,
    Orchestrator, TerminalRunStatus,
};
use meridian_store::Store;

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

fn create_command(thread_id: ThreadId) -> OrchestrationCommand {
    OrchestrationCommand::ThreadCreate {
        command_id: CommandId::new(),
        thread_id,
        project_id: ProjectId::new(),
        title: "Persistent thread".to_owned(),
        model_selection: selection(),
        runtime_mode: RuntimeMode::FullAccess,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        initial_message: Some(MessageInput {
            message_id: MessageId::new(),
            text: "write durable state".to_owned(),
            attachments: vec![],
            output_schema: None,
        }),
    }
}

fn apply(state: &mut ThreadState, decision: &CommandDecision) {
    for event in &decision.events {
        match &event.kind {
            DomainEventKind::ThreadCreated { thread }
            | DomainEventKind::ThreadUpdated { thread } => {
                state.thread = Some(thread.clone());
            }
            DomainEventKind::MessageUpdated { message } => state.messages.push(message.clone()),
            DomainEventKind::RunUpdated { run } => state.runs.push(run.clone()),
            DomainEventKind::TurnItemUpdated { item } => state.turn_items.push(item.clone()),
            DomainEventKind::RuntimeRequestUpdated { request } => {
                state.runtime_requests.push(request.clone())
            }
            DomainEventKind::CheckpointUpdated { checkpoint } => {
                state.checkpoints.push(checkpoint.clone())
            }
            DomainEventKind::GitOperationUpdated { operation } => {
                state.git_operations.push(operation.clone())
            }
            DomainEventKind::ThreadDeleted => *state = ThreadState::default(),
        }
    }
}

#[tokio::test]
async fn command_events_projections_and_outbox_commit_atomically() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("state.sqlite");
    let store = Store::open(&database).await.unwrap();

    let command = create_command(ThreadId::new());
    let decision = Orchestrator::decide(&ThreadState::default(), &command, now()).unwrap();
    let outcome = store
        .append_command(command.clone(), decision.clone())
        .await
        .unwrap();

    assert!(!outcome.duplicate);
    assert!(outcome.first_sequence > 0);
    assert_eq!(
        outcome.last_sequence - outcome.first_sequence + 1,
        decision.events.len() as i64
    );

    let mut expected = ThreadState::default();
    apply(&mut expected, &decision);
    let thread_id = expected.thread.as_ref().unwrap().id.clone();
    let loaded = store.load_thread(thread_id.clone()).await.unwrap();
    assert_eq!(loaded, expected);
    assert_eq!(loaded.messages[0].role, MessageRole::User);
    assert_eq!(loaded.runs[0].status, RunStatus::Queued);

    let events = store.events_after(0, 100).await.unwrap();
    assert_eq!(events.len(), decision.events.len());
    assert!(
        events
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );

    let effects = store.claim_effects(10).await.unwrap();
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].thread_id, thread_id);
    assert!(store.claim_effects(10).await.unwrap().is_empty());
    store
        .complete_effect(effects[0].effect_id.clone(), None)
        .await
        .unwrap();
    assert!(store.claim_effects(10).await.unwrap().is_empty());
}

#[tokio::test]
async fn outbox_holds_the_next_turn_through_provider_cleanup_and_checkpoint_capture() {
    let store = Store::open_in_memory().await.unwrap();
    let thread_id = ThreadId::new();
    let unrelated_thread = ThreadId::new();
    let append = async |command: OrchestrationCommand| {
        let state = store
            .load_thread(command.thread_id().clone())
            .await
            .unwrap();
        let decision = Orchestrator::decide(&state, &command, now()).unwrap();
        store.append_command(command, decision).await.unwrap();
    };
    append(create_command(thread_id.clone())).await;
    append(OrchestrationCommand::MessageDispatch {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: "second".into(),
        attachments: vec![],
        output_schema: None,
    })
    .await;
    append(create_command(unrelated_thread.clone())).await;
    let state = store.load_thread(thread_id.clone()).await.unwrap();
    let first_id = &state.runs[0].id;
    let second_id = &state.runs[1].id;

    let claimed = store.claim_effects(10).await.unwrap();
    assert_eq!(claimed.len(), 2);
    assert!(claimed.iter().any(|job| job.thread_id == unrelated_thread));
    let first = claimed
        .iter()
        .find(|job| job.thread_id == thread_id)
        .unwrap();
    assert_eq!(first.run_id.as_ref(), Some(first_id));
    append(OrchestrationCommand::ProviderTurnFinished {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: first_id.clone(),
        status: TerminalRunStatus::Completed,
        error: None,
    })
    .await;
    assert!(store.claim_effects(10).await.unwrap().is_empty());
    store
        .complete_effect(first.effect_id.clone(), None)
        .await
        .unwrap();
    let claimed = store.claim_effects(10).await.unwrap();
    let [checkpoint] = claimed.as_slice() else {
        panic!("expected only the first turn's checkpoint")
    };
    assert!(matches!(
        checkpoint.intent,
        EffectIntent::CaptureCheckpoint { .. }
    ));
    assert_eq!(checkpoint.run_id.as_ref(), Some(first_id));
    assert!(store.claim_effects(10).await.unwrap().is_empty());
    store
        .complete_effect(checkpoint.effect_id.clone(), None)
        .await
        .unwrap();
    let claimed = store.claim_effects(10).await.unwrap();
    let [second] = claimed.as_slice() else {
        panic!("expected the second turn")
    };
    assert_eq!(second.run_id.as_ref(), Some(second_id));
}

#[tokio::test]
async fn a_pending_commit_holds_the_next_turn_and_its_record_survives_reload() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("state.sqlite");
    let store = Store::open(&database).await.unwrap();
    let thread_id = ThreadId::new();
    let append = async |command: OrchestrationCommand| {
        let state = store
            .load_thread(command.thread_id().clone())
            .await
            .unwrap();
        let decision = Orchestrator::decide(&state, &command, now()).unwrap();
        store.append_command(command, decision).await.unwrap();
    };
    // The thread's first turn is queued; the user commits before it starts.
    append(create_command(thread_id.clone())).await;
    let operation_id = GitOperationId::new();
    append(OrchestrationCommand::GitOperationRequest {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        operation_id: operation_id.clone(),
        action: GitAction::Commit {
            message: "Save work".to_owned(),
            paths: vec![],
        },
        allow_default_branch: false,
    })
    .await;

    let claimed = store.claim_effects(10).await.unwrap();
    let [git] = claimed.as_slice() else {
        panic!("the turn must wait for the commit, got {claimed:?}")
    };
    assert!(matches!(git.intent, EffectIntent::RunGitOperation { .. }));
    for command in [
        OrchestrationCommand::GitOperationStarted {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            operation_id: operation_id.clone(),
            head: Some("abc".to_owned()),
        },
        OrchestrationCommand::GitOperationSettled {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            operation_id: operation_id.clone(),
            result: GitOperationResult::Succeeded(GitOutcome {
                commit: Some("def".to_owned()),
                ..GitOutcome::default()
            }),
        },
    ] {
        append(command).await;
    }
    store
        .complete_effect(git.effect_id.clone(), None)
        .await
        .unwrap();
    let claimed = store.claim_effects(10).await.unwrap();
    assert!(
        matches!(claimed.as_slice(), [turn] if matches!(turn.intent, EffectIntent::StartProviderTurn { .. })),
        "the settled commit releases the turn, got {claimed:?}"
    );

    drop(store);
    let reopened = Store::open(&database).await.unwrap();
    let state = reopened.load_thread(thread_id).await.unwrap();
    let [operation] = state.git_operations.as_slice() else {
        panic!("expected the commit record")
    };
    assert_eq!(operation.id, operation_id);
    assert_eq!(operation.status, GitOperationStatus::Succeeded);
    assert_eq!(operation.head_before.as_deref(), Some("abc"));
    assert_eq!(
        operation
            .outcome
            .as_ref()
            .and_then(|outcome| outcome.commit.as_deref()),
        Some("def")
    );
}

#[tokio::test]
async fn a_revert_waits_for_the_last_snapshot_and_holds_the_next_turn() {
    use meridian_core::domain::CheckpointFile;
    use meridian_core::orchestration::CheckpointCapture;
    use meridian_core::revert::{RevertResult, RevertStatus};

    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("state.sqlite");
    let store = Store::open(&database).await.unwrap();
    let thread_id = ThreadId::new();
    let append = async |command: OrchestrationCommand| {
        let state = store
            .load_thread(command.thread_id().clone())
            .await
            .unwrap();
        let decision = Orchestrator::decide(&state, &command, now()).unwrap();
        store.append_command(command, decision).await.unwrap();
    };
    let claim = async || {
        let mut claimed = store.claim_effects(10).await.unwrap();
        assert!(claimed.len() <= 1, "one at a time, got {claimed:?}");
        claimed.pop()
    };
    let done = async |effect: meridian_store::OutboxEffect| {
        store.complete_effect(effect.effect_id, None).await.unwrap();
    };
    let finished = |run_id| OrchestrationCommand::ProviderTurnFinished {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id,
        status: TerminalRunStatus::Completed,
        error: None,
    };
    let captured = |run_id| OrchestrationCommand::CheckpointCaptured {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id,
        capture: CheckpointCapture {
            commit_id: Some("after".into()),
            parent_commit_id: Some("before".into()),
            files: vec![CheckpointFile {
                path: "a.txt".into(),
                added_lines: 1,
                removed_lines: 0,
            }],
            ..CheckpointCapture::default()
        },
    };
    let send = || OrchestrationCommand::MessageDispatch {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: "next".into(),
        attachments: vec![],
        output_schema: None,
    };

    append(create_command(thread_id.clone())).await;
    let turn = claim().await.unwrap();
    let first = turn.run_id.clone().unwrap();
    append(finished(first.clone())).await;
    done(turn).await;
    let capture = claim().await.unwrap();
    append(captured(first)).await;
    done(capture).await;

    // The second turn is over, its snapshot is not taken yet, and a third
    // is waiting.
    append(send()).await;
    let turn = claim().await.unwrap();
    let second = turn.run_id.clone().unwrap();
    append(finished(second.clone())).await;
    done(turn).await;
    append(send()).await;
    let state = store.load_thread(thread_id.clone()).await.unwrap();
    let checkpoint_id = state.checkpoints[0].id.clone();
    append(OrchestrationCommand::CheckpointRevertRequest {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        checkpoint_id: checkpoint_id.clone(),
        plan: "plan".into(),
    })
    .await;

    let capture = claim().await.unwrap();
    assert!(matches!(
        capture.intent,
        EffectIntent::CaptureCheckpoint { .. }
    ));
    assert!(claim().await.is_none(), "the revert waits for the snapshot");
    append(captured(second)).await;
    done(capture).await;
    let revert = claim().await.unwrap();
    assert!(matches!(revert.intent, EffectIntent::RevertFiles { .. }));
    assert!(claim().await.is_none(), "the turn waits for the revert");
    append(OrchestrationCommand::CheckpointRevertSettled {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        checkpoint_id,
        result: RevertResult::Failed {
            message: "no".into(),
        },
    })
    .await;
    done(revert).await;
    let turn = claim().await.unwrap();
    assert!(matches!(
        turn.intent,
        EffectIntent::StartProviderTurn { .. }
    ));

    let reopened = Store::open(&database).await.unwrap();
    let state = reopened.load_thread(thread_id).await.unwrap();
    let revert = state.checkpoints[0].revert.as_ref().unwrap();
    assert_eq!(revert.status, RevertStatus::Failed);
    assert_eq!(revert.error.as_deref(), Some("no"));
}

fn rows_for_thread(database: &std::path::Path, thread_id: &ThreadId) -> Vec<(String, i64)> {
    let connection = rusqlite::Connection::open(database).unwrap();
    [
        "events",
        "command_receipts",
        "outbox_effects",
        "projection_threads",
        "projection_messages",
        "projection_runs",
        "projection_turn_items",
        "projection_runtime_requests",
        "projection_checkpoints",
    ]
    .map(|table| {
        let count = connection
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE thread_id=?1"),
                [thread_id.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        (table.to_owned(), count)
    })
    .to_vec()
}

fn attachment_rows(database: &std::path::Path) -> i64 {
    rusqlite::Connection::open(database)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM message_attachments", [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[tokio::test]
async fn deleting_a_thread_purges_its_rows_and_cleans_files_after_earlier_effects() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("state.sqlite");
    let store = Store::open(&database).await.unwrap();
    let append = async |command: OrchestrationCommand, files: Vec<Vec<u8>>| {
        let state = store
            .load_thread(command.thread_id().clone())
            .await
            .unwrap();
        let decision = Orchestrator::decide(&state, &command, now()).unwrap();
        store
            .append_command_with_files(command, decision, files)
            .await
            .unwrap()
    };
    let thread_id = ThreadId::new();
    let kept = ThreadId::new();
    let mut create = create_command(thread_id.clone());
    if let OrchestrationCommand::ThreadCreate {
        initial_message: Some(message),
        ..
    } = &mut create
    {
        message.attachments = vec![meridian_core::domain::Attachment {
            name: "shot.png".into(),
            media_type: "image/png".into(),
            size: 3,
            sha256: "abc".into(),
        }];
    }
    append(create, vec![vec![1, 2, 3]]).await;
    append(create_command(kept.clone()), vec![]).await;
    assert_eq!(attachment_rows(&database), 1);
    let kept_before = rows_for_thread(&database, &kept);

    // Finish the turn, leaving its checkpoint capture running.
    let claimed = store.claim_effects(10).await.unwrap();
    let turn = claimed
        .iter()
        .find(|job| job.thread_id == thread_id)
        .unwrap();
    let run_id = turn.run_id.clone().unwrap();
    append(
        OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        },
        vec![],
    )
    .await;
    store
        .complete_effect(turn.effect_id.clone(), None)
        .await
        .unwrap();
    let [checkpoint] = store.claim_effects(10).await.unwrap().try_into().unwrap();
    append(
        OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            archived: true,
        },
        vec![],
    )
    .await;
    let delete = OrchestrationCommand::ThreadDelete {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        archived_before: None,
    };
    let outcome = append(delete.clone(), vec![]).await;

    assert_eq!(
        store.load_thread(thread_id.clone()).await.unwrap(),
        ThreadState::default()
    );
    assert!(
        store
            .list_threads()
            .await
            .unwrap()
            .iter()
            .all(|thread| thread.id != thread_id)
    );
    let rows = rows_for_thread(&database, &thread_id);
    let count = |table: &str| rows.iter().find(|(name, _)| name == table).unwrap().1;
    assert_eq!(count("events"), 1, "only the deletion event remains");
    assert_eq!(count("command_receipts"), 1, "only the deletion receipt");
    for table in [
        "projection_threads",
        "projection_messages",
        "projection_runs",
        "projection_turn_items",
        "projection_runtime_requests",
        "projection_checkpoints",
    ] {
        assert_eq!(count(table), 0, "{table}");
    }
    assert_eq!(attachment_rows(&database), 0, "attachment bytes are freed");
    assert_eq!(rows_for_thread(&database, &kept), kept_before);
    let events = store
        .events_after(outcome.first_sequence - 1, 10)
        .await
        .unwrap();
    assert!(matches!(
        events[..],
        [ref stored] if stored.event.kind == DomainEventKind::ThreadDeleted
    ));
    assert!(
        store
            .append_command(delete, CommandDecision::default())
            .await
            .unwrap()
            .duplicate
    );

    // The running capture and the pending session close finish before cleanup.
    let claimed = store.claim_effects(10).await.unwrap();
    let [close] = claimed.as_slice() else {
        panic!("expected only the session close, got {claimed:?}")
    };
    assert!(matches!(
        close.intent,
        EffectIntent::CloseProviderSession { .. }
    ));
    for job in [&checkpoint, close] {
        assert!(store.claim_effects(10).await.unwrap().is_empty());
        store
            .complete_effect(job.effect_id.clone(), None)
            .await
            .unwrap();
    }
    let [cleanup] = store.claim_effects(10).await.unwrap().try_into().unwrap();
    assert!(matches!(
        cleanup.intent,
        EffectIntent::DeleteThreadFiles { .. }
    ));
    store
        .complete_effect(cleanup.effect_id, None)
        .await
        .unwrap();
    store
        .forget_finished_effects(thread_id.clone())
        .await
        .unwrap();
    assert_eq!(count_outbox(&database, &thread_id), 0);
}

fn count_outbox(database: &std::path::Path, thread_id: &ThreadId) -> i64 {
    rusqlite::Connection::open(database)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM outbox_effects WHERE thread_id=?1",
            [thread_id.as_str()],
            |row| row.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn archived_before_lists_only_threads_archived_by_the_cutoff() {
    let store = Store::open_in_memory().await.unwrap();
    let mut archived = vec![];
    for days in [40, 10] {
        let thread_id = ThreadId::new();
        let command = create_command(thread_id.clone());
        let decision = Orchestrator::decide(&ThreadState::default(), &command, now()).unwrap();
        store.append_command(command, decision).await.unwrap();
        let mut state = store.load_thread(thread_id.clone()).await.unwrap();
        let run_id = state.runs[0].id.clone();
        for command in [
            OrchestrationCommand::RunCancelQueued {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id,
            },
            OrchestrationCommand::ThreadArchive {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                archived: true,
            },
        ] {
            let at = now() - chrono::TimeDelta::days(days);
            let decision = Orchestrator::decide(&state, &command, at).unwrap();
            for event in &decision.events {
                state.apply(event);
            }
            store.append_command(command, decision).await.unwrap();
        }
        archived.push(thread_id);
    }
    let never = ThreadId::new();
    let command = create_command(never);
    let decision = Orchestrator::decide(&ThreadState::default(), &command, now()).unwrap();
    store.append_command(command, decision).await.unwrap();

    let cutoff = now() - chrono::TimeDelta::days(30);
    let expired = store.archived_before(cutoff, None, 10).await.unwrap();
    assert_eq!(
        expired.iter().map(|thread| &thread.id).collect::<Vec<_>>(),
        vec![&archived[0]]
    );
    let all = store.archived_before(now(), None, 10).await.unwrap();
    assert_eq!(
        all.iter().map(|thread| &thread.id).collect::<Vec<_>>(),
        vec![&archived[0], &archived[1]],
        "oldest archive first"
    );
    let [first] = store
        .archived_before(now(), None, 1)
        .await
        .unwrap()
        .try_into()
        .unwrap();
    let after = Some((first.archived_at.unwrap(), first.id.clone()));
    let next = store
        .archived_before(now(), after.clone(), 10)
        .await
        .unwrap();
    assert_eq!(
        next.iter().map(|thread| &thread.id).collect::<Vec<_>>(),
        vec![&archived[1]],
        "the next page starts after the cursor"
    );
    let after_last = Some((next[0].archived_at.unwrap(), next[0].id.clone()));
    assert!(
        store
            .archived_before(now(), after_last, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn duplicate_command_receipt_prevents_second_append() {
    let store = Store::open_in_memory().await.unwrap();
    let command = create_command(ThreadId::new());
    let decision = Orchestrator::decide(&ThreadState::default(), &command, now()).unwrap();

    let first = store
        .append_command(command.clone(), decision.clone())
        .await
        .unwrap();
    let second = store.append_command(command, decision).await.unwrap();

    assert!(!first.duplicate);
    assert!(second.duplicate);
    assert_eq!(first.first_sequence, second.first_sequence);
    assert_eq!(first.last_sequence, second.last_sequence);
    let events = store.events_after(0, 100).await.unwrap();
    assert_eq!(events.len(), 4);
}

#[tokio::test]
async fn projections_survive_database_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("state.sqlite");
    let command = create_command(ThreadId::new());
    let decision = Orchestrator::decide(&ThreadState::default(), &command, now()).unwrap();
    let mut expected = ThreadState::default();
    apply(&mut expected, &decision);
    let thread_id = expected.thread.as_ref().unwrap().id.clone();

    {
        let store = Store::open(&database).await.unwrap();
        store.append_command(command, decision).await.unwrap();
    }

    let reopened = Store::open(&database).await.unwrap();
    let loaded = reopened.load_thread(thread_id).await.unwrap();
    assert_eq!(loaded, expected);
    assert_eq!(reopened.list_threads().await.unwrap().len(), 1);
}

#[tokio::test]
async fn project_projection_round_trips() {
    let store = Store::open_in_memory().await.unwrap();
    let project = Project {
        id: ProjectId::new(),
        title: "Meridian".to_owned(),
        workspace_root: "/tmp/meridian".to_owned(),
        created_at: now(),
        updated_at: now(),
        archived_at: None,
    };
    store.upsert_project(project.clone()).await.unwrap();
    assert_eq!(
        store.get_project(project.id.clone()).await.unwrap(),
        Some(project)
    );
}

#[tokio::test]
async fn open_failures_are_reported_instead_of_hanging() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("not-a-dir");
    std::fs::write(&blocker, "file").unwrap();
    let result = Store::open(blocker.join("state.sqlite")).await;
    assert!(result.is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn store_serves_a_single_threaded_runtime_from_its_own_thread() {
    let store = Store::open_in_memory().await.unwrap();
    let (a, b) = tokio::join!(store.list_threads(), store.list_projects());
    assert!(a.unwrap().is_empty() && b.unwrap().is_empty());
}

#[tokio::test]
async fn retried_sends_stay_duplicates_after_a_queued_edit() {
    let store = Store::open_in_memory().await.unwrap();
    let thread_id = ThreadId::new();
    let create = create_command(thread_id.clone());
    let decision = Orchestrator::decide(&ThreadState::default(), &create, now()).unwrap();
    let receipt = store.append_command(create, decision).await.unwrap();
    let state = store.load_thread(thread_id.clone()).await.unwrap();
    let message_id = state.messages[0].id.clone();
    let edit = OrchestrationCommand::RunEditQueued {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: state.runs[0].id.clone(),
        text: "write durable state twice".to_owned(),
    };
    let decision = Orchestrator::decide(&state, &edit, now()).unwrap();
    store.append_command(edit, decision).await.unwrap();
    assert_eq!(
        store.load_thread(thread_id.clone()).await.unwrap().messages[0].text,
        "write durable state twice"
    );

    let retried = store
        .submitted_message(
            thread_id.clone(),
            message_id.clone(),
            "write durable state".to_owned(),
            vec![],
        )
        .await
        .unwrap()
        .expect("the original send is recognised");
    assert!(retried.duplicate);
    assert_eq!(
        (retried.first_sequence, retried.last_sequence),
        (receipt.first_sequence, receipt.last_sequence)
    );
    assert!(matches!(
        store
            .submitted_message(
                thread_id,
                message_id,
                "write durable state twice".to_owned(),
                vec![],
            )
            .await,
        Err(meridian_store::StoreError::MessageIdConflict)
    ));
}

/// A second connection writes while a command commits: another app instance
/// migrating the database before it is refused, or a backup tool. The command
/// has to wait its turn. Giving up loses it, and with it the run it settles.
#[tokio::test]
async fn a_command_waits_for_another_writer_instead_of_failing() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("state.sqlite");
    let store = Store::open(&database).await.unwrap();
    let mut other = rusqlite::Connection::open(&database).unwrap();
    let writing = other
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    writing
        .execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (999, 'x')",
            [],
        )
        .unwrap();

    let command = create_command(ThreadId::new());
    let decision = Orchestrator::decide(&ThreadState::default(), &command, now()).unwrap();
    let append = store.append_command(command, decision);
    tokio::pin!(append);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut append)
            .await
            .is_err(),
        "the command did not wait for the other writer"
    );
    writing.commit().unwrap();
    append.await.unwrap();
}

/// MCP hosts, the desktop and `meridian serve` can start at the same moment.
#[tokio::test]
async fn a_new_database_opened_by_several_at_once_opens_for_all() {
    for _ in 0..50 {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().join("state.sqlite");
        let mut opens = tokio::task::JoinSet::new();
        for _ in 0..8 {
            opens.spawn(Store::open(path.clone()));
        }
        while let Some(opened) = opens.join_next().await {
            opened.unwrap().unwrap();
        }
    }
}
