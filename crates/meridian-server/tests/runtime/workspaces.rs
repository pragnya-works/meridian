use super::agents::FileWritingProvider;
use super::wait_for_run_status;
use meridian_core::domain::{InteractionMode, ModelSelection, RunStatus, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::ProviderRegistry;
use meridian_server::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime, UpdateThreadInput,
};
use meridian_store::Store;
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::time::{Duration, timeout};

#[tokio::test]
async fn completed_turn_captures_a_durable_git_checkpoint_end_to_end() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join(".gitignore"), "target/\n").unwrap();
    let nested = workspace.join("nested-repo");
    std::fs::create_dir_all(&nested).unwrap();
    let init = std::process::Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_LITERAL_PATHSPECS")
        .arg("init")
        .arg("-q")
        .arg(&nested)
        .status()
        .unwrap();
    assert!(init.success());
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(FileWritingProvider("file-writing")));
    let runtime = Runtime::with_workspace(store, providers, temp.path().to_owned(), true)
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();

    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Checkpoint test".to_owned(),
            workspace_root: workspace.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Checkpoint turn".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "file-writing".to_owned(),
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
                text: "pub fn generated() -> u32 { 42 }\n".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();

    timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await {
                Ok(batch)
                    if batch.iter().any(|stored| {
                        matches!(
                            &stored.event.kind,
                            DomainEventKind::CheckpointUpdated { checkpoint }
                                if checkpoint.thread_id == thread_id
                        )
                    }) =>
                {
                    return;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("event stream closed"),
            }
        }
    })
    .await
    .expect("timed out waiting for checkpoint");

    let state = runtime.load_thread(thread_id).await.unwrap();
    assert_eq!(state.checkpoints.len(), 1);
    let checkpoint = &state.checkpoints[0];
    assert_eq!(
        checkpoint.status,
        meridian_core::domain::CheckpointStatus::Completed
    );
    assert!(checkpoint.commit_id.is_some());
    assert!(checkpoint.parent_commit_id.is_some());
    assert!(
        !checkpoint
            .files
            .iter()
            .any(|file| file.path == ".gitignore")
    );
    assert!(
        checkpoint
            .files
            .iter()
            .any(|file| file.path == "nested-repo/src/lib.rs" && file.added_lines == 1)
    );
    assert!(!checkpoint.files.iter().any(|file| file.path == "target/"));
    let diff = checkpoint.diff.as_deref().unwrap_or_default();
    assert!(diff.contains("diff --git"));
    assert!(diff.contains("+pub fn generated() -> u32 { 42 }"));
}

#[tokio::test]
async fn isolated_thread_uses_a_git_worktree_end_to_end() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "test@example.com"],
        vec!["config", "user.name", "Test"],
    ] {
        let status = std::process::Command::new("git")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_LITERAL_PATHSPECS")
            .args(&args)
            .current_dir(&workspace)
            .status()
            .unwrap();
        assert!(status.success());
    }
    std::fs::write(workspace.join("base.txt"), "base").unwrap();
    for args in [vec!["add", "base.txt"], vec!["commit", "-qm", "base"]] {
        let status = std::process::Command::new("git")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_LITERAL_PATHSPECS")
            .args(&args)
            .current_dir(&workspace)
            .status()
            .unwrap();
        assert!(status.success());
    }

    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(FileWritingProvider("file-writing")));
    providers.register(Arc::new(FileWritingProvider("other-agent")));
    let runtime = Runtime::with_workspace(store, providers, temp.path().to_owned(), false)
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Worktree test".to_owned(),
            workspace_root: workspace.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Isolated turn".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "file-writing".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: true,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "write the file".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();

    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    wait_for_run_status(&mut events, &state.runs[0].id, RunStatus::Completed).await;
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    let thread = state.thread.unwrap();
    let worktree = thread.worktree_path.expect("worktree path missing");
    let file = "nested-repo/src/lib.rs";
    let path = std::path::Path::new(&worktree).join(file);
    assert_eq!(thread.branch, Some(format!("meridian/{thread_id}")));
    assert!(!workspace.join(file).exists());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "write the file");
    assert!(std::path::Path::new(&worktree).starts_with(temp.path()));
    assert!(state.checkpoints.is_empty());
    assert!(!temp.path().join("checkpoints").exists());

    runtime
        .update_thread(UpdateThreadInput {
            thread_id: thread_id.clone(),
            title: None,
            model_selection: Some(ModelSelection {
                provider_instance_id: "other-agent".to_owned(),
                ..thread.model_selection
            }),
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: Some(false),
        })
        .await
        .unwrap();
    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "write it again".to_owned(),
        })
        .await
        .unwrap();
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    wait_for_run_status(&mut events, &state.runs[1].id, RunStatus::Completed).await;
    let thread = runtime
        .load_thread(thread_id)
        .await
        .unwrap()
        .thread
        .unwrap();
    assert!(thread.worktree_isolation);
    assert_eq!(thread.worktree_path, Some(worktree));
    assert_eq!(thread.model_selection.provider_instance_id, "other-agent");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "write it again");
    assert!(!workspace.join(file).exists());
}

#[tokio::test]
async fn isolated_turn_in_a_non_git_folder_fails_without_launching_the_provider() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("plain-folder");
    std::fs::create_dir(&workspace).unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(FileWritingProvider("file-writing")));
    let store = Store::open_in_memory().await.unwrap();
    let runtime = Runtime::with_workspace(store, providers, temp.path().to_owned(), false)
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Plain folder".to_owned(),
            workspace_root: workspace.to_str().unwrap().to_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Isolated turn".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "file-writing".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: true,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "write the file".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    wait_for_run_status(&mut events, &state.runs[0].id, RunStatus::Failed).await;
    let state = runtime.load_thread(thread_id).await.unwrap();
    assert!(state.thread.unwrap().worktree_path.is_none());
    let run = &state.runs[0];
    assert!(run.started_at.is_none());
    assert!(run.error.as_deref().unwrap().contains("worktree error"));
    assert!(!workspace.join("nested-repo").exists());
}
