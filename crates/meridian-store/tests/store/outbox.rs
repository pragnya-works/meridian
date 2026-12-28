use super::{create_command, now};
use meridian_core::git::{GitAction, GitOperationResult, GitOperationStatus, GitOutcome};
use meridian_core::ids::{CommandId, GitOperationId, MessageId, ThreadId};
use meridian_core::orchestration::{
    EffectIntent, OrchestrationCommand, Orchestrator, TerminalRunStatus,
};
use meridian_store::Store;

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

#[tokio::test]
async fn a_branchs_files_are_copied_before_anything_can_change_or_remove_them() {
    use meridian_core::domain::CheckpointFile;
    use meridian_core::orchestration::{CheckpointCapture, ForkPoint};

    let store = Store::open_in_memory().await.unwrap();
    let append = async |command: OrchestrationCommand| {
        let state = store
            .load_thread(command.thread_id().clone())
            .await
            .unwrap();
        let decision = Orchestrator::decide(&state, &command, now()).unwrap();
        store.append_command(command, decision).await.unwrap();
    };
    let claim = async || {
        let claimed = store.claim_effects(10).await.unwrap();
        let mut named = claimed
            .iter()
            .map(|job| {
                let kind = match &job.intent {
                    EffectIntent::PinForkFiles { .. } => "pin",
                    EffectIntent::StartProviderTurn { .. } => "start",
                    EffectIntent::RevertFiles { .. } => "revert",
                    EffectIntent::CaptureCheckpoint { .. } => "capture",
                    EffectIntent::DeleteThreadFiles { .. } => "delete",
                    _ => "other",
                };
                (kind, job.thread_id.clone(), job.effect_id.clone())
            })
            .collect::<Vec<_>>();
        named.sort();
        named
    };
    let done = async |id: &str, error: Option<String>| {
        store.complete_effect(id.to_owned(), error).await.unwrap();
    };
    let isolated = |thread_id: &ThreadId| {
        let mut command = create_command(thread_id.clone());
        if let OrchestrationCommand::ThreadCreate {
            worktree_isolation, ..
        } = &mut command
        {
            *worktree_isolation = true;
        }
        command
    };
    let finished = |thread_id: &ThreadId, run_id| OrchestrationCommand::ProviderTurnFinished {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id,
        status: TerminalRunStatus::Completed,
        error: None,
    };
    let say = |thread_id: &ThreadId| OrchestrationCommand::MessageDispatch {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: "next".into(),
        attachments: vec![],
        output_schema: None,
    };
    let branch = async |source: &ThreadId| {
        let run_id = store.load_thread(source.clone()).await.unwrap().runs[0]
            .id
            .clone();
        let fork_id = ThreadId::new();
        append(OrchestrationCommand::ThreadFork {
            command_id: CommandId::new(),
            thread_id: source.clone(),
            fork_id: fork_id.clone(),
            point: ForkPoint::After { run_id },
        })
        .await;
        fork_id
    };
    let prepare = async |thread_id: &ThreadId| {
        append(isolated(thread_id)).await;
        let turn = claim().await.remove(0);
        let run = store.load_thread(thread_id.clone()).await.unwrap().runs[0]
            .id
            .clone();
        append(finished(thread_id, run.clone())).await;
        done(&turn.2, None).await;
        let capture = claim().await.remove(0);
        append(OrchestrationCommand::CheckpointCaptured {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run,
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
        })
        .await;
        done(&capture.2, None).await;
    };

    let original = ThreadId::new();
    prepare(&original).await;
    let child = branch(&original).await;
    let grandchild = branch(&child).await;
    let checkpoint_id = store
        .load_thread(original.clone())
        .await
        .unwrap()
        .checkpoints[0]
        .id
        .clone();
    append(OrchestrationCommand::CheckpointRevertRequest {
        command_id: CommandId::new(),
        thread_id: original.clone(),
        checkpoint_id,
        plan: "plan".into(),
    })
    .await;
    for thread in [&original, &child, &grandchild] {
        append(say(thread)).await;
    }

    let [("pin", copied, first)] = &claim().await[..] else {
        panic!("only the copy of the original's files may run");
    };
    assert_eq!(copied, &original);
    assert_eq!(
        claim().await,
        [],
        "a running copy holds everything back too"
    );
    done(first, None).await;
    let ready = claim().await;
    let kinds = ready.iter().map(|job| (job.0, &job.1)).collect::<Vec<_>>();
    assert_eq!(kinds, [("pin", &child), ("revert", &original)]);
    done(&ready[0].2, Some("the copy failed".into())).await;
    let mut ready = claim().await;
    ready.sort_by_key(|job| job.1 != child);
    let kinds = ready.iter().map(|job| (job.0, &job.1)).collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [("start", &child), ("start", &grandchild)],
        "a failed copy lets the branches go on to say so"
    );

    let source = ThreadId::new();
    for job in &ready {
        done(&job.2, None).await;
    }
    prepare(&source).await;
    let waiting = branch(&source).await;
    for thread in [&source, &waiting] {
        append(OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id: thread.clone(),
            archived: true,
        })
        .await;
        append(OrchestrationCommand::ThreadDelete {
            command_id: CommandId::new(),
            thread_id: thread.clone(),
            archived_before: None,
        })
        .await;
    }
    let claimed = claim().await;
    let kinds = |jobs: &[(&str, ThreadId, String)]| {
        jobs.iter()
            .filter(|job| job.0 != "other")
            .map(|job| (job.0.to_owned(), job.1.clone()))
            .collect::<Vec<_>>()
    };
    let only_the_copy = [("pin".to_owned(), source.clone())];
    assert_eq!(
        kinds(&claimed),
        only_the_copy,
        "deleting waits for the copy"
    );
    for job in claimed.iter().filter(|job| job.0 == "other") {
        done(&job.2, None).await;
    }
    assert_eq!(claim().await, [], "and keeps waiting while it runs");
    let pin = claimed.iter().find(|job| job.0 == "pin").unwrap();
    done(&pin.2, None).await;
    let removed = kinds(&claim().await);
    for thread in [&source, &waiting] {
        assert!(
            removed.contains(&("delete".to_owned(), thread.clone())),
            "{removed:?}"
        );
    }
}
