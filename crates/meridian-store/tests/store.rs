#![expect(clippy::disallowed_methods)]

#[path = "store/deletion.rs"]
mod deletion;
#[path = "store/fork.rs"]
mod fork;
#[path = "store/ordering.rs"]
mod ordering;
#[path = "store/outbox.rs"]
mod outbox;
#[path = "store/output.rs"]
mod output;
#[path = "store/rewind.rs"]
mod rewind;
#[path = "store/streamed.rs"]
mod streamed;

use chrono::{TimeZone, Utc};
use meridian_core::domain::{
    InteractionMode, MessageRole, ModelSelection, Project, RunStatus, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, DomainEventKind, MessageInput, OrchestrationCommand, Orchestrator,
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

#[tokio::test]
async fn the_text_of_an_item_is_kept_once() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("state.sqlite");
    let store = Store::open(&database).await.unwrap();
    let thread_id = ThreadId::new();
    let command = create_command(thread_id.clone());
    let decision = Orchestrator::decide(&ThreadState::default(), &command, now()).unwrap();
    store.append_command(command, decision).await.unwrap();
    let connection = rusqlite::Connection::open(&database).unwrap();
    let copies = || -> i64 {
        let query = "SELECT COUNT(*) FROM projection_turn_items WHERE text IS NOT NULL";
        connection.query_row(query, [], |row| row.get(0)).unwrap()
    };
    assert_eq!(copies(), 0);
    let written_by_an_older_build = "UPDATE projection_turn_items SET text='write durable state'";
    connection.execute(written_by_an_older_build, []).unwrap();
    assert_eq!(copies(), 1);

    let state = store.load_thread(thread_id.clone()).await.unwrap();
    let cancel = OrchestrationCommand::RunCancelQueued {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: state.runs[0].id.clone(),
    };
    let decision = Orchestrator::decide(&state, &cancel, now()).unwrap();
    store.append_command(cancel, decision).await.unwrap();
    assert_eq!(copies(), 0, "saving the item again lets go of the old copy");
    let text = store.load_thread(thread_id).await.unwrap().turn_items[0]
        .text
        .clone();
    assert_eq!(text.as_deref(), Some("write durable state"));
}

#[tokio::test]
async fn a_legacy_writer_cannot_erase_a_rewind_but_an_explicit_undo_can() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("state.sqlite");
    let id = ThreadId::new();
    let store = Store::open(&database).await.unwrap();
    let append = async |command: OrchestrationCommand| {
        let state = store.load_thread(id.clone()).await.unwrap();
        let decision = Orchestrator::decide(&state, &command, now()).unwrap();
        store.append_command(command, decision).await.unwrap();
    };
    append(create_command(id.clone())).await;
    let run = store.load_thread(id.clone()).await.unwrap().runs[0]
        .id
        .clone();
    append(OrchestrationCommand::ProviderTurnFinished {
        command_id: CommandId::new(),
        thread_id: id.clone(),
        run_id: run.clone(),
        status: meridian_core::orchestration::TerminalRunStatus::Completed,
        error: None,
    })
    .await;
    let rewind_id = CommandId::new();
    append(OrchestrationCommand::ThreadRewind {
        command_id: rewind_id.clone(),
        thread_id: id.clone(),
        run_id: run,
        files: None,
    })
    .await;
    let path = database.clone();
    tokio::task::spawn_blocking(move || {
        let connection = rusqlite::Connection::open(path).unwrap();
        let error = connection.execute("UPDATE projection_threads SET title='legacy',payload_json=json_remove(payload_json,'$.rewind')", []).unwrap_err();
        assert!(error.to_string().contains("supports thread rewind"),"{error}");
    }).await.unwrap();
    let saved = store.load_thread(id.clone()).await.unwrap();
    assert_eq!(saved.rewound.runs.len(), 1);
    assert_eq!(saved.thread.unwrap().rewind.unwrap().id, rewind_id);
    append(OrchestrationCommand::ThreadRewindUndo {
        command_id: CommandId::new(),
        thread_id: id.clone(),
        rewind_id,
    })
    .await;
    drop(store);
    let reopened = Store::open(database)
        .await
        .unwrap()
        .load_thread(id)
        .await
        .unwrap();
    assert_eq!(reopened.runs.len(), 1);
    assert!(reopened.thread.unwrap().rewind.is_none());
}
