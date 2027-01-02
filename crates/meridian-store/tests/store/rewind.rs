use super::{create_command, now};
use meridian_core::domain::{CheckpointFile, ThreadState};
use meridian_core::ids::{CheckpointId, CommandId, RunId, ThreadId};
use meridian_core::orchestration::{
    CheckpointCapture, CommandDecision, EffectIntent, OrchestrationCommand, Orchestrator,
    RewindFiles, TerminalRunStatus,
};
use meridian_store::{Store, StoreError};

async fn append(store: &Store, command: OrchestrationCommand) {
    let thread_id = command.thread_id().clone();
    let state = store.load_thread(thread_id).await.unwrap();
    let decision = Orchestrator::decide(&state, &command, now()).unwrap();
    store.append_command(command, decision).await.unwrap();
}

fn rewind(
    command_id: &CommandId,
    thread_id: &ThreadId,
    run_id: &RunId,
    files: Option<RewindFiles>,
) -> OrchestrationCommand {
    OrchestrationCommand::ThreadRewind {
        command_id: command_id.clone(),
        thread_id: thread_id.clone(),
        run_id: run_id.clone(),
        files,
    }
}

async fn refused(store: &Store, command: OrchestrationCommand) {
    let looked_up = store.receipt(command.clone()).await;
    assert!(
        matches!(looked_up, Err(StoreError::CommandIdConflict)),
        "{command:?}: {looked_up:?}"
    );
    let appended = store
        .append_command(command.clone(), CommandDecision::default())
        .await;
    assert!(
        matches!(appended, Err(StoreError::CommandIdConflict)),
        "{command:?}: {appended:?}"
    );
}

fn rows(database: &std::path::Path, count: &str) -> i64 {
    rusqlite::Connection::open(database)
        .unwrap()
        .query_row(count, [], |row| row.get(0))
        .unwrap()
}

fn older_build_adds_a_run(database: &std::path::Path) -> rusqlite::Result<usize> {
    rusqlite::Connection::open(database)?.execute(
        "INSERT INTO projection_runs(run_id,thread_id,ordinal,status,created_at,payload_json)
         SELECT 'older-build',thread_id,99,'queued',created_at,'{\"metadata\":{}}'
         FROM projection_threads",
        [],
    )
}

#[tokio::test]
async fn a_rewind_receipt_survives_a_restart_and_only_answers_the_same_request() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("state.sqlite");
    let id = ThreadId::new();
    let store = Store::open(&database).await.unwrap();
    append(&store, create_command(id.clone())).await;
    let run = store.load_thread(id.clone()).await.unwrap().runs[0]
        .id
        .clone();
    let finished = OrchestrationCommand::ProviderTurnFinished {
        command_id: CommandId::new(),
        thread_id: id.clone(),
        run_id: run.clone(),
        status: TerminalRunStatus::Completed,
        error: None,
    };
    append(&store, finished).await;
    let rewind_id = CommandId::new();
    let asked = rewind(&rewind_id, &id, &run, None);
    append(&store, asked.clone()).await;
    let expected = store.load_thread(id.clone()).await.unwrap();
    let events = store.events_after(0, 100).await.unwrap().len();
    drop(store);

    let store = Store::open(&database).await.unwrap();
    assert_eq!(store.load_thread(id.clone()).await.unwrap(), expected);
    assert!(store.receipt(asked).await.unwrap().unwrap().duplicate);
    let files = RewindFiles {
        checkpoint_id: CheckpointId::new(),
        plan: "plan".into(),
    };
    refused(&store, rewind(&rewind_id, &id, &RunId::new(), None)).await;
    refused(&store, rewind(&rewind_id, &id, &run, Some(files))).await;
    refused(&store, rewind(&rewind_id, &ThreadId::new(), &run, None)).await;
    let other_kind = OrchestrationCommand::ThreadRewindUndo {
        rewind_id: rewind_id.clone(),
        command_id: rewind_id.clone(),
        thread_id: id.clone(),
    };
    refused(&store, other_kind).await;
    assert_eq!(store.events_after(0, 100).await.unwrap().len(), events);

    let undo_id = CommandId::new();
    let undo = |rewind_id: CommandId| OrchestrationCommand::ThreadRewindUndo {
        rewind_id,
        command_id: undo_id.clone(),
        thread_id: id.clone(),
    };
    append(&store, undo(rewind_id.clone())).await;
    let restored = store.load_thread(id.clone()).await.unwrap();
    assert!(restored.rewound.is_empty());
    assert_eq!(restored.runs.len(), 1);
    assert_eq!(restored.runs[0].id, run);
    let replay = store.receipt(undo(rewind_id)).await.unwrap().unwrap();
    assert!(replay.duplicate);
    refused(&store, undo(CommandId::new())).await;

    append(&store, rewind(&CommandId::new(), &id, &run, None)).await;
    let older = database.clone();
    let refused_by_the_database =
        tokio::task::spawn_blocking(move || older_build_adds_a_run(&older));
    let error = refused_by_the_database.await.unwrap().unwrap_err();
    assert!(
        error.to_string().contains("supports thread rewind"),
        "{error}"
    );
    let hidden = store.load_thread(id.clone()).await.unwrap().rewound;
    assert_eq!((hidden.runs.len(), hidden.messages.len()), (1, 1));
    let thread = store.load_thread(id.clone()).await.unwrap().thread.unwrap();
    let delete = OrchestrationCommand::ProjectThreadDelete {
        command_id: CommandId::new(),
        thread_id: id.clone(),
        project_id: thread.project_id,
    };
    append(&store, delete).await;
    assert_eq!(store.load_thread(id).await.unwrap(), ThreadState::default());
    drop(store);
    for count in [
        "SELECT COUNT(*) FROM command_fingerprints",
        "SELECT COUNT(*) FROM projection_threads",
        "SELECT COUNT(*) FROM projection_messages",
        "SELECT COUNT(*) FROM projection_runs",
        "SELECT COUNT(*) FROM projection_turn_items",
        "SELECT COUNT(*) FROM projection_runtime_requests",
        "SELECT COUNT(*) FROM projection_checkpoints",
        "SELECT COUNT(*) FROM projection_git_operations",
    ] {
        assert_eq!(rows(&database, count), 0, "{count}");
    }
}

#[tokio::test]
async fn files_are_not_restored_until_the_agents_session_has_closed() {
    let store = Store::open_in_memory().await.unwrap();
    let id = ThreadId::new();
    append(&store, create_command(id.clone())).await;
    let run = store.load_thread(id.clone()).await.unwrap().runs[0]
        .id
        .clone();
    let finished = OrchestrationCommand::ProviderTurnFinished {
        command_id: CommandId::new(),
        thread_id: id.clone(),
        run_id: run.clone(),
        status: TerminalRunStatus::Completed,
        error: None,
    };
    append(&store, finished).await;
    let captured = OrchestrationCommand::CheckpointCaptured {
        command_id: CommandId::new(),
        thread_id: id.clone(),
        run_id: run.clone(),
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
    append(&store, captured).await;
    for effect in store.claim_effects(10).await.unwrap() {
        store.complete_effect(effect.effect_id, None).await.unwrap();
    }
    for effect in store.claim_effects(10).await.unwrap() {
        store.complete_effect(effect.effect_id, None).await.unwrap();
    }
    let state = store.load_thread(id.clone()).await.unwrap();
    let files = RewindFiles {
        checkpoint_id: state.checkpoints[0].id.clone(),
        plan: "plan".into(),
    };
    append(&store, rewind(&CommandId::new(), &id, &run, Some(files))).await;
    let claimed = store.claim_effects(10).await.unwrap();
    let [close] = claimed.as_slice() else {
        panic!("expected only the session to close, got {claimed:?}")
    };
    assert!(matches!(
        close.intent,
        EffectIntent::CloseProviderSession { .. }
    ));
    store
        .complete_effect(close.effect_id.clone(), None)
        .await
        .unwrap();
    let claimed = store.claim_effects(10).await.unwrap();
    let [revert] = claimed.as_slice() else {
        panic!("expected the files to follow, got {claimed:?}")
    };
    assert!(matches!(revert.intent, EffectIntent::RevertFiles { .. }));
}
