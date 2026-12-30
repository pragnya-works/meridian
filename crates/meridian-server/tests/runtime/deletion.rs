use super::agents::FileWritingProvider;
use super::{replay_runtime, wait_for_run_status};
use meridian_core::domain::{InteractionMode, ModelSelection, RunStatus, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::ProviderRegistry;
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime};
use meridian_store::{Store, StoredEvent};
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::time::{Duration, timeout};

pub(super) fn git(cwd: &std::path::Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_LITERAL_PATHSPECS")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn finished_thread(
    runtime: &Runtime,
    events: &mut broadcast::Receiver<Vec<StoredEvent>>,
    project_id: &ProjectId,
    provider: &str,
    worktree_isolation: bool,
) -> ThreadId {
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id: project_id.clone(),
            title: "Short-lived".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: provider.to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "work".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    wait_for_run_status(events, &state.runs[0].id, RunStatus::Completed).await;
    thread_id
}

#[tokio::test]
async fn deleting_an_archived_thread_removes_it_for_every_reader() {
    let (runtime, _store) = replay_runtime().await;
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Delete".to_owned(),
            workspace_root: std::env::temp_dir().display().to_string(),
        })
        .await
        .unwrap();
    let thread_id = finished_thread(&runtime, &mut events, &project_id, "replay", false).await;

    let refused = runtime.delete_thread(thread_id.clone()).await.unwrap_err();
    assert!(
        refused.to_string().contains("archive the thread"),
        "{refused}"
    );
    runtime
        .set_thread_archived(thread_id.clone(), true)
        .await
        .unwrap();
    runtime.delete_thread(thread_id.clone()).await.unwrap();

    timeout(Duration::from_secs(60), async {
        loop {
            let batch = events.recv().await.unwrap();
            if batch.iter().any(|stored| {
                stored.event.thread_id == thread_id
                    && stored.event.kind == DomainEventKind::ThreadDeleted
            }) {
                return;
            }
        }
    })
    .await
    .expect("deletion was not broadcast");
    assert!(runtime.list_threads().await.unwrap().is_empty());
    assert_eq!(
        runtime.load_thread(thread_id.clone()).await.unwrap(),
        Default::default()
    );
    let send = runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "anyone there?".to_owned(),
        })
        .await;
    assert!(send.unwrap_err().to_string().contains("does not exist"));
    let again = runtime.delete_thread(thread_id).await.unwrap_err();
    assert!(again.to_string().contains("does not exist"), "{again}");
}

#[tokio::test]
async fn retention_deletes_expired_archives_but_keeps_worktrees_with_unsaved_work() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    git(&workspace, &["init", "-q"]);
    git(&workspace, &["config", "user.email", "test@example.com"]);
    git(&workspace, &["config", "user.name", "Test"]);
    std::fs::write(workspace.join("base.txt"), "base").unwrap();
    git(&workspace, &["add", "base.txt"]);
    git(&workspace, &["commit", "-qm", "base"]);
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(FileWritingProvider("file-writing")));
    let runtime = Runtime::with_workspace(store, providers, temp.path().join("data"), false)
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Retention".to_owned(),
            workspace_root: workspace.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let unsaved = finished_thread(&runtime, &mut events, &project_id, "file-writing", true).await;
    let plain = finished_thread(&runtime, &mut events, &project_id, "file-writing", false).await;
    let open = finished_thread(&runtime, &mut events, &project_id, "file-writing", false).await;
    for thread_id in [&unsaved, &plain] {
        runtime
            .set_thread_archived(thread_id.clone(), true)
            .await
            .unwrap();
    }

    let now = chrono::Utc::now();
    assert_eq!(runtime.delete_expired_archives(now).await.unwrap(), 0);
    let expired = now + meridian_core::domain::Thread::ARCHIVE_RETENTION;
    assert_eq!(runtime.delete_expired_archives(expired).await.unwrap(), 1);
    let ids = || async {
        let mut ids = runtime
            .list_threads()
            .await
            .unwrap()
            .into_iter()
            .map(|thread| thread.id)
            .collect::<Vec<_>>();
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        ids
    };
    let mut expected = vec![unsaved.clone(), open.clone()];
    expected.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    assert_eq!(
        ids().await,
        expected,
        "the unsaved worktree keeps its thread"
    );

    let worktree = runtime
        .load_thread(unsaved.clone())
        .await
        .unwrap()
        .thread
        .unwrap()
        .worktree_path
        .unwrap();
    let worktree = std::path::Path::new(&worktree);
    git(worktree, &["add", "-A"]);
    git(worktree, &["commit", "-qm", "keep the agent's work"]);
    assert_eq!(runtime.delete_expired_archives(expired).await.unwrap(), 1);
    assert_eq!(ids().await, vec![open]);
}
