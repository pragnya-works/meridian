#![expect(clippy::disallowed_methods)]

use chrono::{TimeZone, Utc};
use meridian_core::domain::{
    Attachment, InteractionMode, ModelSelection, Project, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, DomainEventKind, EffectIntent, MessageInput, OrchestrationCommand,
    Orchestrator,
};
use meridian_store::{Store, StoreError};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

fn project(id: &ProjectId) -> Project {
    Project {
        id: id.clone(),
        title: "Doomed".to_owned(),
        workspace_root: "/tmp/doomed".to_owned(),
        created_at: now(),
        updated_at: now(),
        archived_at: None,
    }
}

async fn idle_thread(store: &Store, project_id: &ProjectId) -> ThreadId {
    let thread_id = ThreadId::new();
    let create = OrchestrationCommand::ThreadCreate {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        project_id: project_id.clone(),
        title: "Thread".to_owned(),
        model_selection: ModelSelection {
            provider_instance_id: "replay".to_owned(),
            model: None,
            options: Default::default(),
        },
        runtime_mode: RuntimeMode::FullAccess,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        initial_message: Some(MessageInput {
            message_id: MessageId::new(),
            text: "look".to_owned(),
            attachments: vec![Attachment {
                name: "a.txt".to_owned(),
                media_type: "text/plain".to_owned(),
                size: 3,
                sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
                    .to_owned(),
            }],
            output_schema: None,
        }),
    };
    submit(store, create, vec![b"abc".to_vec()]).await;
    let state = store.load_thread(thread_id.clone()).await.unwrap();
    submit(
        store,
        OrchestrationCommand::RunCancelQueued {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: state.runs[0].id.clone(),
        },
        vec![],
    )
    .await;
    thread_id
}

async fn submit(store: &Store, command: OrchestrationCommand, files: Vec<Vec<u8>>) {
    let state = store
        .load_thread(command.thread_id().clone())
        .await
        .unwrap();
    let decision = Orchestrator::decide(&state, &command, now()).unwrap();
    store
        .append_command_with_files(command, decision, files)
        .await
        .unwrap();
}

async fn deletion(
    store: &Store,
    thread_id: &ThreadId,
    project_id: &ProjectId,
) -> (OrchestrationCommand, CommandDecision) {
    let state = store.load_thread(thread_id.clone()).await.unwrap();
    let command = OrchestrationCommand::ProjectThreadDelete {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        project_id: project_id.clone(),
    };
    let decision = Orchestrator::decide(&state, &command, now()).unwrap();
    (command, decision)
}

async fn pending_effects(store: &Store) -> Vec<EffectIntent> {
    let effects = store.claim_effects(100).await.unwrap();
    for effect in &effects {
        store
            .release_effect(effect.effect_id.clone())
            .await
            .unwrap();
    }
    effects.into_iter().map(|effect| effect.intent).collect()
}

#[tokio::test]
async fn a_partial_deletion_rolls_back_and_keeps_the_whole_project() {
    let store = Store::open_in_memory().await.unwrap();
    let project_id = ProjectId::new();
    store.upsert_project(project(&project_id)).await.unwrap();
    let first = idle_thread(&store, &project_id).await;
    let second = idle_thread(&store, &project_id).await;
    let events_before = store.events_after(0, 1000).await.unwrap();
    let effects_before = pending_effects(&store).await;

    let only_first = vec![deletion(&store, &first, &project_id).await];
    let error = store
        .delete_project(project_id.clone(), only_first)
        .await
        .unwrap_err();
    assert!(matches!(error, StoreError::ProjectNotEmpty), "{error}");

    assert!(
        store
            .get_project(project_id.clone())
            .await
            .unwrap()
            .is_some()
    );
    for thread_id in [&first, &second] {
        let state = store.load_thread(thread_id.clone()).await.unwrap();
        assert!(state.thread.is_some(), "a rolled back thread survives");
        assert_eq!(state.messages.len(), 1);
    }
    assert_eq!(store.events_after(0, 1000).await.unwrap(), events_before);
    assert_eq!(pending_effects(&store).await, effects_before);
    let message_id = store.load_thread(first).await.unwrap().messages[0]
        .id
        .clone();
    assert_eq!(store.attachment_bytes(message_id, 0).await.unwrap(), b"abc");
}

#[tokio::test]
async fn deleting_removes_the_project_and_its_threads_durably() {
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("state.sqlite");
    let store = Store::open(&path).await.unwrap();
    let project_id = ProjectId::new();
    let kept_project = ProjectId::new();
    store.upsert_project(project(&project_id)).await.unwrap();
    store.upsert_project(project(&kept_project)).await.unwrap();
    let first = idle_thread(&store, &project_id).await;
    let second = idle_thread(&store, &project_id).await;
    let kept = idle_thread(&store, &kept_project).await;
    let message_id = store.load_thread(first.clone()).await.unwrap().messages[0]
        .id
        .clone();

    let deletions = vec![
        deletion(&store, &first, &project_id).await,
        deletion(&store, &second, &project_id).await,
    ];
    let outcome = store
        .delete_project(project_id.clone(), deletions)
        .await
        .unwrap()
        .expect("the project existed");
    assert!(!outcome.duplicate);
    let committed = store
        .events_after(outcome.first_sequence - 1, 10)
        .await
        .unwrap()
        .into_iter()
        .filter(|event| event.sequence <= outcome.last_sequence)
        .collect::<Vec<_>>();
    assert_eq!(committed.len(), 2);
    assert!(
        committed
            .iter()
            .all(|stored| stored.event.kind == DomainEventKind::ThreadDeleted)
    );
    let effects = pending_effects(&store).await;
    for thread_id in [&first, &second] {
        let closes = effects.iter().position(|effect| {
            matches!(effect, EffectIntent::CloseProviderSession { thread_id: id, .. } if id == thread_id)
        });
        let files = effects.iter().position(|effect| {
            matches!(effect, EffectIntent::DeleteThreadFiles { thread_id: id, .. } if id == thread_id)
        });
        assert!(closes.is_some(), "the session is released");
        assert!(
            files.is_none(),
            "file cleanup waits for the session to close"
        );
    }
    drop(store);

    let store = Store::open(&path).await.unwrap();
    assert!(
        store
            .get_project(project_id.clone())
            .await
            .unwrap()
            .is_none()
    );
    let projects = store.list_projects().await.unwrap();
    assert_eq!(
        projects.iter().map(|p| &p.id).collect::<Vec<_>>(),
        [&kept_project]
    );
    let threads = store.list_threads().await.unwrap();
    assert_eq!(threads.iter().map(|t| &t.id).collect::<Vec<_>>(), [&kept]);
    for thread_id in [&first, &second] {
        assert_eq!(
            store.load_thread(thread_id.clone()).await.unwrap(),
            ThreadState::default()
        );
    }
    assert!(
        store
            .find_attachment_bytes(message_id, 0)
            .await
            .unwrap()
            .is_none(),
        "attachment bytes go with their messages"
    );
    let remaining = store.events_after(0, 1000).await.unwrap();
    assert!(remaining.iter().all(|stored| {
        stored.event.thread_id == kept || stored.event.kind == DomainEventKind::ThreadDeleted
    }));

    assert!(
        store
            .delete_project(project_id, vec![])
            .await
            .unwrap()
            .is_none(),
        "a deleted project reports that it is gone"
    );
}

#[tokio::test]
async fn an_empty_project_is_deleted_without_events() {
    let store = Store::open_in_memory().await.unwrap();
    let project_id = ProjectId::new();
    store.upsert_project(project(&project_id)).await.unwrap();
    let outcome = store
        .delete_project(project_id.clone(), vec![])
        .await
        .unwrap()
        .unwrap();
    assert_eq!((outcome.first_sequence, outcome.last_sequence), (0, 0));
    assert!(store.list_projects().await.unwrap().is_empty());
}
