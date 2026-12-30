#![expect(clippy::disallowed_methods)]

use super::fixture::{git, repository};
use super::host::WritingAgent;
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::git::{GitAction, GitFailureKind, GitOperationStatus};
use meridian_core::ids::{GitOperationId, ProjectId, ThreadId};
use meridian_core::orchestration::DomainEventKind;
use meridian_provider::ProviderRegistry;
use meridian_server::git::{self, Checkout};
use meridian_server::hosting::Hosting;
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use std::path::Path;
use std::sync::Arc;
use tokio::time::{Duration, timeout};

#[tokio::test]
async fn a_commit_repeated_after_a_restart_is_not_made_twice() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, _remote) = repository(temp.path());
    git(&repo, &["switch", "-q", "-c", "feature"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    let checkout = Checkout {
        cwd: &repo,
        branch: Some("feature"),
    };
    let before = git::head(&repo).await;
    let paths = ["a.txt".to_owned()];
    let first = git::commit(checkout, "Add a", &paths, false, before.as_deref())
        .await
        .unwrap();
    let repeated = git::commit(checkout, "Add a", &paths, false, before.as_deref())
        .await
        .unwrap();
    assert_eq!(repeated.commit, first.commit);
    assert_eq!(git(&repo, &["rev-list", "--count", "main..feature"]), "1");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "?? b.txt");

    let nothing = git::commit(checkout, "Add a", &paths, false, None).await;
    assert_eq!(nothing.unwrap_err().kind, GitFailureKind::NothingToCommit);
    let elsewhere = Checkout {
        cwd: &repo,
        branch: Some("meridian/thr_other"),
    };
    assert_eq!(
        git::commit(elsewhere, "Add b", &[], false, None)
            .await
            .unwrap_err()
            .kind,
        GitFailureKind::BranchMismatch
    );
}

#[tokio::test]
async fn an_operation_interrupted_by_a_restart_finishes_once() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, _remote) = repository(temp.path());
    git(&repo, &["switch", "-q", "-c", "feature"]);
    finishes_once_after_a_restart(temp.path(), &repo).await;
    assert_eq!(git(&repo, &["rev-list", "--count", "main..feature"]), "1");
}

#[tokio::test]
async fn a_first_commit_interrupted_by_a_restart_finishes_once() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "feature"]);
    git(&repo, &["config", "user.email", "dev@example.com"]);
    git(&repo, &["config", "user.name", "Dev"]);
    finishes_once_after_a_restart(temp.path(), &repo).await;
    assert_eq!(git(&repo, &["rev-list", "--count", "HEAD"]), "1");
}

async fn finishes_once_after_a_restart(root: &Path, repo: &Path) {
    use meridian_core::orchestration::{OrchestrationCommand, Orchestrator};
    let repo = repo.to_path_buf();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    let database = root.join("state.sqlite");
    let project_id = ProjectId::new();
    let thread_id = ThreadId::new();
    let operation_id = GitOperationId::new();
    let before = git::head_before_write(&repo).await;
    assert!(before.is_some());
    {
        let store = Store::open(&database).await.unwrap();
        let now = chrono::Utc::now();
        store
            .upsert_project(meridian_core::domain::Project {
                id: project_id.clone(),
                title: "Repo".to_owned(),
                workspace_root: repo.to_string_lossy().into_owned(),
                created_at: now,
                updated_at: now,
                archived_at: None,
            })
            .await
            .unwrap();
        for command in [
            OrchestrationCommand::ThreadCreate {
                command_id: meridian_core::ids::CommandId::new(),
                thread_id: thread_id.clone(),
                project_id: project_id.clone(),
                title: "Restart".to_owned(),
                model_selection: ModelSelection {
                    provider_instance_id: "writer".to_owned(),
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: None,
            },
            OrchestrationCommand::GitOperationRequest {
                command_id: meridian_core::ids::CommandId::new(),
                thread_id: thread_id.clone(),
                operation_id: operation_id.clone(),
                action: GitAction::Commit {
                    message: "Add a".to_owned(),
                    paths: vec![],
                },
                allow_default_branch: false,
            },
            OrchestrationCommand::GitOperationStarted {
                command_id: meridian_core::ids::CommandId::new(),
                thread_id: thread_id.clone(),
                operation_id: operation_id.clone(),
                head: before.clone(),
            },
        ] {
            let state = store.load_thread(thread_id.clone()).await.unwrap();
            let decision = Orchestrator::decide(&state, &command, now).unwrap();
            store.append_command(command, decision).await.unwrap();
        }
        assert_eq!(store.claim_effects(10).await.unwrap().len(), 1);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "Add a"]);
    }
    let committed = git(&repo, &["rev-parse", "HEAD"]);

    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(WritingAgent));
    let runtime = Runtime::with_workspace_and_hosting(
        Store::open(&database).await.unwrap(),
        providers,
        root.join("data"),
        false,
        Hosting::default(),
    )
    .await
    .unwrap();
    let mut events = runtime.subscribe_events();
    let operation = timeout(Duration::from_secs(60), async {
        loop {
            let state = runtime.load_thread(thread_id.clone()).await.unwrap();
            let operation = state.git_operations[0].clone();
            if operation.status.is_terminal() {
                return operation;
            }
            let _ = events.recv().await;
        }
    })
    .await
    .expect("the restarted worker never finished the commit");
    assert_eq!(
        operation.status,
        GitOperationStatus::Succeeded,
        "{operation:?}"
    );
    assert_eq!(
        operation.outcome.unwrap().commit.as_deref(),
        Some(committed.as_str())
    );
}

#[tokio::test]
async fn the_worker_records_an_unborn_branch_as_its_starting_head() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "feature"]);
    git(&repo, &["config", "user.email", "dev@example.com"]);
    git(&repo, &["config", "user.name", "Dev"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(WritingAgent));
    let runtime = Runtime::with_workspace_and_hosting(
        Store::open_in_memory().await.unwrap(),
        providers,
        temp.path().join("data"),
        false,
        Hosting::default(),
    )
    .await
    .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Repo".to_owned(),
            workspace_root: repo.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "First".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "writer".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: None,
        })
        .await
        .unwrap();
    let operation_id = GitOperationId::new();
    runtime
        .request_git_operation(
            thread_id.clone(),
            operation_id.clone(),
            GitAction::Commit {
                message: "Start".to_owned(),
                paths: vec![],
            },
            false,
        )
        .await
        .unwrap();
    let operation = timeout(Duration::from_secs(60), async {
        loop {
            let batch = events.recv().await.unwrap();
            for stored in batch {
                if let DomainEventKind::GitOperationUpdated { operation } = stored.event.kind
                    && operation.id == operation_id
                    && operation.status.is_terminal()
                {
                    return operation;
                }
            }
        }
    })
    .await
    .expect("the commit never finished");
    assert_eq!(
        operation.status,
        GitOperationStatus::Succeeded,
        "{operation:?}"
    );
    assert_eq!(operation.head_before.as_deref(), Some(git::UNBORN_HEAD));
    assert_eq!(operation.outcome.unwrap().commit, git::head(&repo).await);
}
