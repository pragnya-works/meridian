use super::{create_command, now};
use meridian_core::domain::ThreadState;
use meridian_core::ids::{CommandId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, DomainEventKind, EffectIntent, OrchestrationCommand, Orchestrator,
    TerminalRunStatus,
};
use meridian_store::Store;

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
        .query_row("SELECT COUNT(*) FROM attachment_blobs", [], |row| {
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
            sha256: "039058c6f2c0cb492c533b0a4d14ef77cc0f78abccced5287d84a1a2011cfb81".into(),
        }];
    }
    append(create, vec![vec![1, 2, 3]]).await;
    append(create_command(kept.clone()), vec![]).await;
    assert_eq!(attachment_rows(&database), 1);
    let kept_before = rows_for_thread(&database, &kept);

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
