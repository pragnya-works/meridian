use super::host::{RecordingHost, WritingAgent};
use meridian_core::domain::{InteractionMode, ModelSelection, RunStatus, RuntimeMode};
use meridian_core::git::{GitAction, GitOperation};
use meridian_core::ids::{GitOperationId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::ProviderRegistry;
use meridian_server::hosting::Hosting;
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::{Store, StoredEvent};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::time::{Duration, timeout};

pub(super) fn git(cwd: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_LITERAL_PATHSPECS")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub(super) fn repository(root: &Path) -> (PathBuf, PathBuf) {
    let remote = root.join("remote.git");
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(
        root,
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            remote.to_str().unwrap(),
        ],
    );
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "dev@example.com"]);
    git(&repo, &["config", "user.name", "Dev"]);
    std::fs::write(repo.join("README.md"), "base\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-qm", "Initial commit"]);
    git(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
    git(&repo, &["remote", "set-head", "origin", "main"]);
    (repo, remote)
}

pub(super) struct Fixture {
    pub(super) _temp: tempfile::TempDir,
    pub(super) repo: PathBuf,
    pub(super) remote: PathBuf,
    pub(super) runtime: Runtime,
    pub(super) events: broadcast::Receiver<Vec<StoredEvent>>,
    pub(super) host: Arc<RecordingHost>,
    pub(super) project_id: ProjectId,
}

pub(super) async fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let (repo, remote) = repository(temp.path());
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(WritingAgent));
    let host = Arc::new(RecordingHost::default());
    let runtime = Runtime::with_workspace_and_hosting(
        Store::open_in_memory().await.unwrap(),
        providers,
        temp.path().join("data"),
        false,
        Hosting::new(vec![host.clone()]),
    )
    .await
    .unwrap();
    let events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Repo".to_owned(),
            workspace_root: repo.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    Fixture {
        _temp: temp,
        repo,
        remote,
        runtime,
        events,
        host,
        project_id,
    }
}

impl Fixture {
    pub(super) async fn thread(&mut self, file: &str, isolated: bool) -> ThreadId {
        let thread_id = ThreadId::new();
        self.runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id: self.project_id.clone(),
                title: "Ship it".to_owned(),
                model_selection: ModelSelection {
                    provider_instance_id: "writer".to_owned(),
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: isolated,
                initial_message: Some(MessageInput {
                    message_id: MessageId::new(),
                    text: file.to_owned(),
                    attachments: vec![],
                    output_schema: None,
                }),
            })
            .await
            .unwrap();
        let run_id = self
            .runtime
            .load_thread(thread_id.clone())
            .await
            .unwrap()
            .runs[0]
            .id
            .clone();
        self.wait(|kind| {
            matches!(kind, DomainEventKind::RunUpdated { run }
                if run.id == run_id && run.status == RunStatus::Completed)
        })
        .await;
        thread_id
    }

    pub(super) async fn worktree(&self, thread_id: &ThreadId) -> PathBuf {
        let thread = self
            .runtime
            .load_thread(thread_id.clone())
            .await
            .unwrap()
            .thread
            .unwrap();
        PathBuf::from(thread.worktree_path.unwrap())
    }

    async fn wait(&mut self, matches: impl Fn(&DomainEventKind) -> bool) {
        timeout(Duration::from_secs(20), async {
            loop {
                match self.events.recv().await {
                    Ok(batch) if batch.iter().any(|stored| matches(&stored.event.kind)) => return,
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => panic!("event stream closed"),
                }
            }
        })
        .await
        .expect("timed out waiting for an event");
    }

    pub(super) async fn run(
        &mut self,
        thread_id: &ThreadId,
        action: GitAction,
        allow_default_branch: bool,
    ) -> GitOperation {
        let operation_id = GitOperationId::new();
        self.runtime
            .request_git_operation(
                thread_id.clone(),
                operation_id.clone(),
                action,
                allow_default_branch,
            )
            .await
            .unwrap();
        self.wait(|kind| {
            matches!(kind, DomainEventKind::GitOperationUpdated { operation }
                if operation.id == operation_id && operation.status.is_terminal())
        })
        .await;
        self.runtime
            .load_thread(thread_id.clone())
            .await
            .unwrap()
            .git_operations
            .into_iter()
            .find(|operation| operation.id == operation_id)
            .unwrap()
    }
}
