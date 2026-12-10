//! Commit, push and pull requests through the runtime against real Git
//! repositories and a local bare remote.

use async_trait::async_trait;
use meridian_core::domain::{InteractionMode, ModelSelection, RunStatus, RuntimeMode};
use meridian_core::git::{
    GitAction, GitFailureKind, GitOperation, GitOperationStatus, PullRequestRef,
};
use meridian_core::ids::{GitOperationId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_provider::{
    IsolatedPrompt, ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError,
    ProviderEvent, ProviderRegistry, ProviderTurnRequest, ReplayProvider,
};
use meridian_server::git::{self, Checkout, DiffScope, FileChange};
use meridian_server::hosting::{
    HostAdapter, HostCapabilities, Hosting, HostingInfo, PullRequestRequest,
};
use meridian_server::workspace_files::{WorkspaceFile, WorkspaceFileInput};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::{Store, StoredEvent};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use tokio::time::{Duration, timeout};

/// Writes the file its prompt names, then finishes the turn. Drafts come
/// from the replay provider.
struct WritingAgent;

#[async_trait]
impl ProviderDriver for WritingAgent {
    fn instance_id(&self) -> &str {
        "writer"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "writer".to_owned(),
            display_name: "Writer".to_owned(),
            driver: "test".to_owned(),
            capabilities: ProviderCapabilities {
                isolated_prompts: true,
                ..ProviderCapabilities::default()
            },
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let (thread_id, run_id) = (request.thread.id.clone(), request.run.id.clone());
        let cwd = request
            .thread
            .worktree_path
            .clone()
            .unwrap_or(request.workspace_root.clone());
        std::fs::write(Path::new(&cwd).join(&request.prompt.text), "agent work\n")
            .map_err(|error| ProviderError::Runtime(error.to_string()))?;
        events
            .send(ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: meridian_core::orchestration::TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }

    async fn answer_isolated_prompt(
        &self,
        request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        ReplayProvider::default()
            .answer_isolated_prompt(request)
            .await
    }
}

/// A host that serves every remote and records what it was asked to open.
#[derive(Default)]
struct RecordingHost {
    opened: Mutex<Vec<(String, String, String, bool)>>,
}

#[async_trait]
impl HostAdapter for RecordingHost {
    fn info(&self) -> HostingInfo {
        HostingInfo {
            name: "Test host".to_owned(),
            capabilities: HostCapabilities {
                pull_requests: true,
                draft_pull_requests: true,
            },
            setup_hint: None,
        }
    }

    fn serves(&self, _url: &str) -> bool {
        true
    }

    async fn find_pull_request(
        &self,
        _cwd: &Path,
        _remote_url: &str,
        head: &str,
    ) -> Result<Option<PullRequestRef>, meridian_core::git::GitFailure> {
        let opened = self.opened.lock().unwrap();
        Ok(opened
            .iter()
            .position(|(opened_head, ..)| opened_head == head)
            .map(|index| pull_request(index + 1)))
    }

    async fn create_pull_request(
        &self,
        _cwd: &Path,
        _remote_url: &str,
        request: &PullRequestRequest<'_>,
    ) -> Result<PullRequestRef, meridian_core::git::GitFailure> {
        let mut opened = self.opened.lock().unwrap();
        opened.push((
            request.head.to_owned(),
            request.base.to_owned(),
            request.title.to_owned(),
            request.draft,
        ));
        Ok(pull_request(opened.len()))
    }
}

fn pull_request(number: usize) -> PullRequestRef {
    PullRequestRef {
        number: number as u64,
        url: format!("https://example.test/pull/{number}"),
    }
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        // Keeps a hostile process environment out of the fixture itself, so
        // a green run proves the server's own scrubbing.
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

/// A repository on `main` with one commit, pushed to a bare `origin`.
fn repository(root: &Path) -> (PathBuf, PathBuf) {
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

struct Fixture {
    _temp: tempfile::TempDir,
    repo: PathBuf,
    remote: PathBuf,
    runtime: Runtime,
    events: broadcast::Receiver<Vec<StoredEvent>>,
    host: Arc<RecordingHost>,
    project_id: ProjectId,
}

async fn fixture() -> Fixture {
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
    /// A thread whose finished first turn wrote `file`.
    async fn thread(&mut self, file: &str, isolated: bool) -> ThreadId {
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

    async fn worktree(&self, thread_id: &ThreadId) -> PathBuf {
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

    /// Requests an operation and waits for its committed outcome.
    async fn run(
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
        // The durable record, not the event, is what every client reads.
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

#[tokio::test]
async fn a_worktree_thread_commits_pushes_and_opens_a_pull_request() {
    let mut fixture = fixture().await;
    let thread_id = fixture.thread("feature.txt", true).await;
    let worktree = fixture.worktree(&thread_id).await;
    let branch = format!("meridian/{thread_id}");
    let main_head = git(&fixture.repo, &["rev-parse", "HEAD"]);

    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert_eq!(status.branch.as_deref(), Some(branch.as_str()));
    assert_eq!(status.changed_files, 1);
    assert!(!status.on_default_branch);
    let base = status.base.unwrap();
    assert_eq!(
        (base.name.as_str(), base.reference.as_str()),
        ("main", "origin/main")
    );
    assert_eq!(status.hosting.unwrap().name, "Test host");

    let uncommitted = fixture
        .runtime
        .git_diff(thread_id.clone(), DiffScope::Uncommitted)
        .await
        .unwrap();
    assert_eq!(uncommitted.files.len(), 1);
    assert_eq!(uncommitted.files[0].path, "feature.txt");
    assert_eq!(uncommitted.files[0].change, FileChange::Added);
    assert!(uncommitted.patch.contains("+agent work"));
    // Reading the untracked file must not stage it in the thread's index.
    assert_eq!(git(&worktree, &["diff", "--cached", "--name-only"]), "");

    let message = fixture
        .runtime
        .draft_commit_message(thread_id.clone(), vec![])
        .await
        .unwrap();
    assert_eq!(
        message,
        "Update feature.txt\n\nReplay draft covering 1 files."
    );
    let commit = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Add the feature\n\nThe agent wrote it.".to_owned(),
                paths: vec![],
            },
            false,
        )
        .await;
    assert_eq!(commit.status, GitOperationStatus::Succeeded, "{commit:?}");
    let sha = git(
        &fixture.repo,
        &["rev-parse", &format!("refs/heads/{branch}")],
    );
    assert_eq!(
        commit.outcome.unwrap().commit.as_deref(),
        Some(sha.as_str())
    );
    assert_eq!(
        git(&worktree, &["log", "-1", "--format=%B"]),
        "Add the feature\n\nThe agent wrote it."
    );
    assert_eq!(
        git(&worktree, &["log", "-1", "--format=%an <%ae>"]),
        "Dev <dev@example.com>"
    );
    // The project's own checkout never moved.
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), main_head);
    assert_eq!(git(&fixture.repo, &["status", "--porcelain"]), "");

    let branch_diff = fixture
        .runtime
        .git_diff(thread_id.clone(), DiffScope::Branch)
        .await
        .unwrap();
    assert_eq!(branch_diff.against.as_deref(), Some("origin/main"));
    assert_eq!(branch_diff.files[0].path, "feature.txt");

    let push = fixture.run(&thread_id, GitAction::Push, false).await;
    assert_eq!(push.status, GitOperationStatus::Succeeded, "{push:?}");
    let remote_ref = git(
        &fixture.remote,
        &["rev-parse", &format!("refs/heads/{branch}")],
    );
    assert_eq!(remote_ref, sha);
    assert_eq!(
        git(&fixture.remote, &["rev-parse", "refs/heads/main"]),
        main_head
    );
    assert_eq!(
        git(&worktree, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        format!("origin/{branch}")
    );

    let draft = fixture
        .runtime
        .draft_pull_request(thread_id.clone())
        .await
        .unwrap();
    assert_eq!(draft.title, "Update feature.txt");
    let opened = fixture
        .run(
            &thread_id,
            GitAction::CreatePullRequest {
                title: draft.title.clone(),
                body: draft.body,
                draft: true,
            },
            false,
        )
        .await;
    assert_eq!(opened.status, GitOperationStatus::Succeeded, "{opened:?}");
    assert_eq!(opened.outcome.unwrap().pull_request, Some(pull_request(1)));
    assert_eq!(
        *fixture.host.opened.lock().unwrap(),
        vec![(branch.clone(), "main".to_owned(), draft.title, true)]
    );

    // Asking again returns the open pull request instead of a second one.
    let again = fixture
        .run(
            &thread_id,
            GitAction::CreatePullRequest {
                title: "Another".to_owned(),
                body: String::new(),
                draft: false,
            },
            false,
        )
        .await;
    assert_eq!(again.outcome.unwrap().pull_request, Some(pull_request(1)));
    assert_eq!(fixture.host.opened.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_rejected_push_is_durable_state_and_force_is_never_used() {
    let mut fixture = fixture().await;
    let thread_id = fixture.thread("feature.txt", true).await;
    let worktree = fixture.worktree(&thread_id).await;
    let branch = format!("meridian/{thread_id}");
    let commit = |message: &str| GitAction::Commit {
        message: message.to_owned(),
        paths: vec![],
    };
    assert_eq!(
        fixture.run(&thread_id, commit("First"), false).await.status,
        GitOperationStatus::Succeeded
    );
    assert_eq!(
        fixture.run(&thread_id, GitAction::Push, false).await.status,
        GitOperationStatus::Succeeded
    );

    // Someone else pushes to the thread's branch.
    let other = fixture._temp.path().join("other");
    git(
        fixture._temp.path(),
        &[
            "clone",
            "-q",
            "-b",
            &branch,
            fixture.remote.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    git(&other, &["config", "user.email", "other@example.com"]);
    git(&other, &["config", "user.name", "Other"]);
    std::fs::write(other.join("theirs.txt"), "theirs\n").unwrap();
    git(&other, &["add", "theirs.txt"]);
    git(&other, &["commit", "-qm", "Theirs"]);
    git(&other, &["push", "-q"]);
    let theirs = git(&other, &["rev-parse", "HEAD"]);

    std::fs::write(worktree.join("mine.txt"), "mine\n").unwrap();
    assert_eq!(
        fixture.run(&thread_id, commit("Mine"), false).await.status,
        GitOperationStatus::Succeeded
    );
    let rejected = fixture.run(&thread_id, GitAction::Push, false).await;
    assert_eq!(rejected.status, GitOperationStatus::Failed);
    let failure = rejected.failure.unwrap();
    assert_eq!(
        failure.kind,
        GitFailureKind::Diverged,
        "{}",
        failure.message
    );
    assert_eq!(
        git(
            &fixture.remote,
            &["rev-parse", &format!("refs/heads/{branch}")]
        ),
        theirs,
        "the remote keeps the other commit"
    );

    git(&fixture.repo, &["remote", "remove", "origin"]);
    let missing = fixture.run(&thread_id, GitAction::Push, false).await;
    assert_eq!(missing.failure.unwrap().kind, GitFailureKind::NoRemote);
}

#[tokio::test]
async fn the_project_checkout_writes_to_its_default_branch_only_when_confirmed() {
    let mut fixture = fixture().await;
    let thread_id = fixture.thread("notes.txt", false).await;
    let main_head = git(&fixture.repo, &["rev-parse", "HEAD"]);
    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert!(status.on_default_branch);

    let commit = GitAction::Commit {
        message: "Add notes".to_owned(),
        paths: vec!["notes.txt".to_owned()],
    };
    let refused = fixture.run(&thread_id, commit.clone(), false).await;
    assert_eq!(
        refused.failure.map(|failure| failure.kind),
        Some(GitFailureKind::ProtectedBranch)
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), main_head);

    let confirmed = fixture.run(&thread_id, commit, true).await;
    assert_eq!(
        confirmed.status,
        GitOperationStatus::Succeeded,
        "{confirmed:?}"
    );
    assert_eq!(
        git(&fixture.repo, &["log", "-1", "--format=%s"]),
        "Add notes"
    );
    let pushed = fixture.run(&thread_id, GitAction::Push, false).await;
    assert_eq!(
        pushed.failure.map(|failure| failure.kind),
        Some(GitFailureKind::ProtectedBranch),
        "pushing main needs its own confirmation"
    );
}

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
    // The worker ran again with the HEAD it recorded the first time.
    let repeated = git::commit(checkout, "Add a", &paths, false, before.as_deref())
        .await
        .unwrap();
    assert_eq!(repeated.commit, first.commit);
    assert_eq!(git(&repo, &["rev-list", "--count", "main..feature"]), "1");
    // Only the selected file was committed; the other stays untracked.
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
async fn a_failing_commit_hook_is_reported_with_its_output() {
    let mut fixture = fixture().await;
    let thread_id = fixture.thread("feature.txt", true).await;
    let hooks = fixture.repo.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-commit");
    std::fs::write(&hook, "#!/bin/sh\necho 'lint: 2 problems' >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let failed = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Add the feature".to_owned(),
                paths: vec![],
            },
            false,
        )
        .await;
    let failure = failed.failure.unwrap();
    assert_eq!(failure.kind, GitFailureKind::CommitRejected);
    assert!(
        failure.message.contains("lint: 2 problems"),
        "{}",
        failure.message
    );
    let worktree = fixture.worktree(&thread_id).await;
    assert_eq!(git(&worktree, &["rev-list", "--count", "main..HEAD"]), "0");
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

/// The first host process starts a commit on `repo`'s `feature` branch and
/// Git makes it, then the process dies before recording the outcome. The
/// next process must record that commit, not make another or fail.
async fn finishes_once_after_a_restart(root: &Path, repo: &Path) {
    use meridian_core::orchestration::{OrchestrationCommand, Orchestrator};
    let repo = repo.to_path_buf();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    let database = root.join("state.sqlite");
    let project_id = ProjectId::new();
    let thread_id = ThreadId::new();
    let operation_id = GitOperationId::new();
    // What the worker records as it starts.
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
    let operation = timeout(Duration::from_secs(20), async {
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
async fn a_staged_rename_commits_as_one_rename() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, _remote) = repository(temp.path());
    git(&repo, &["switch", "-q", "-c", "feature"]);
    std::fs::write(repo.join("old.rs"), "fn one() {}\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "Add old"]);
    // `git mv` stages both halves of the rename at once.
    git(&repo, &["mv", "old.rs", "new.rs"]);
    std::fs::write(repo.join("unrelated.txt"), "u\n").unwrap();
    let checkout = Checkout {
        cwd: &repo,
        branch: Some("feature"),
    };
    // The row the user checked carries both paths, like the panel sends.
    let paths = ["new.rs".to_owned(), "old.rs".to_owned()];
    let outcome = git::commit(checkout, "Rename old to new", &paths, false, None)
        .await
        .unwrap();
    assert!(outcome.commit.is_some());
    // One rename in the commit, nothing split and nothing left behind.
    let diff = git(
        &repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-status",
            "-r",
            "-M",
            "HEAD",
        ],
    );
    assert_eq!(diff, "R100\told.rs\tnew.rs");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "?? unrelated.txt");
}

#[tokio::test]
async fn an_unstaged_rename_commits_as_one_rename() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, _remote) = repository(temp.path());
    git(&repo, &["switch", "-q", "-c", "feature"]);
    std::fs::write(repo.join("old.rs"), "fn one() {}\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "Add old"]);
    // A plain `mv`: the deletion is in no index entry yet.
    std::fs::rename(repo.join("old.rs"), repo.join("new.rs")).unwrap();
    let checkout = Checkout {
        cwd: &repo,
        branch: Some("feature"),
    };
    let paths = ["new.rs".to_owned(), "old.rs".to_owned()];
    git::commit(checkout, "Rename old to new", &paths, false, None)
        .await
        .unwrap();
    let diff = git(
        &repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-status",
            "-r",
            "-M",
            "HEAD",
        ],
    );
    assert_eq!(diff, "R100\told.rs\tnew.rs");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
}

/// Writes each `(path, contents)` under `root`, creating folders.
fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (path, contents) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
}

/// The diff's files as `(change, previous, path)`, sorted by path.
fn listed(diff: &git::GitDiff) -> Vec<(FileChange, Option<&str>, &str)> {
    let mut files = diff
        .files
        .iter()
        .map(|file| {
            (
                file.change,
                file.previous_path.as_deref(),
                file.path.as_str(),
            )
        })
        .collect::<Vec<_>>();
    files.sort_by_key(|(_, _, path)| *path);
    files
}

#[tokio::test]
async fn a_project_below_the_repository_top_reads_and_commits_only_its_folder() {
    let mut fixture = fixture().await;
    let repo = fixture.repo.clone();
    write_files(
        &repo,
        &[
            ("app/src/lib.rs", "pub fn lib() {}\n"),
            ("app/old.rs", "fn renamed_within_the_project() {}\n"),
            ("app/out.rs", "fn leaves_the_project() {}\n"),
            ("app/bin.dat", "\0\u{1}binary"),
            ("lib/other.rs", "fn outside() {}\n"),
            ("lib/in.rs", "fn enters_the_project() {}\n"),
        ],
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "Lay out the monorepo"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    git(&repo, &["switch", "-q", "-c", "feature"]);
    let app = repo.join("app");
    fixture.project_id = ProjectId::new();
    fixture
        .runtime
        .create_project(CreateProjectInput {
            project_id: fixture.project_id.clone(),
            title: "App".to_owned(),
            workspace_root: app.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    // The agent writes `app/notes.txt`: it works in the project's folder.
    let thread_id = fixture.thread("notes.txt", false).await;

    write_files(
        &repo,
        &[
            ("app/src/lib.rs", "pub fn lib() { changed() }\n"),
            ("app/bin.dat", "\0\u{2}binary"),
            ("app/new/dir/n.txt", "untracked folder\n"),
            ("lib/other.rs", "fn outside() { changed() }\n"),
            ("top.txt", "outside\n"),
        ],
    );
    std::fs::rename(app.join("old.rs"), app.join("renamed.rs")).unwrap();
    // Renames across the project's edge, staged by hand.
    git(&repo, &["mv", "app/out.rs", "lib/out.rs"]);
    git(&repo, &["mv", "lib/in.rs", "app/in.rs"]);

    // Only the project's files, named from the project's folder. A rename
    // across its edge is the half inside it: an addition or a deletion.
    let uncommitted = fixture
        .runtime
        .git_diff(thread_id.clone(), DiffScope::Uncommitted)
        .await
        .unwrap();
    assert_eq!(
        listed(&uncommitted),
        [
            (FileChange::Modified, None, "bin.dat"),
            (FileChange::Added, None, "in.rs"),
            (FileChange::Added, None, "new/dir/n.txt"),
            (FileChange::Added, None, "notes.txt"),
            (FileChange::Deleted, None, "out.rs"),
            (FileChange::Renamed, Some("old.rs"), "renamed.rs"),
            (FileChange::Modified, None, "src/lib.rs"),
        ]
    );
    let binary = uncommitted.files.iter().find(|file| file.path == "bin.dat");
    assert!(binary.unwrap().binary);
    assert!(
        uncommitted
            .patch
            .contains("diff --git a/src/lib.rs b/src/lib.rs\n"),
        "{}",
        uncommitted.patch
    );
    assert!(
        !uncommitted.patch.contains("app/") && !uncommitted.patch.contains("other.rs"),
        "{}",
        uncommitted.patch
    );
    // Every listed path opens in the inspector, which reads it from the
    // project's folder.
    for path in ["src/lib.rs", "new/dir/n.txt", "renamed.rs", "in.rs"] {
        let file = fixture
            .runtime
            .workspace_file(WorkspaceFileInput {
                thread_id: thread_id.clone(),
                path: path.to_owned(),
            })
            .await
            .unwrap();
        assert!(
            matches!(file, WorkspaceFile::Text { .. }),
            "{path}: {file:?}"
        );
    }
    // Git counts the renamed file's two halves; nothing outside counts.
    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert_eq!(status.changed_files, 8);

    // A selected path is taken from the project's folder.
    let selected = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Change the library".to_owned(),
                paths: vec!["src/lib.rs".to_owned()],
            },
            false,
        )
        .await;
    assert_eq!(
        selected.status,
        GitOperationStatus::Succeeded,
        "{selected:?}"
    );
    assert_eq!(
        git(&repo, &["show", "--format=", "--name-only", "HEAD"]),
        "app/src/lib.rs"
    );

    // Committing everything takes what the list showed and nothing else.
    let all = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Finish the app".to_owned(),
                paths: vec![],
            },
            false,
        )
        .await;
    assert_eq!(all.status, GitOperationStatus::Succeeded, "{all:?}");
    let committed = git(
        &repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-status",
            "-r",
            "-M",
            "HEAD",
        ],
    );
    assert_eq!(
        committed.lines().collect::<Vec<_>>(),
        [
            "M\tapp/bin.dat",
            "A\tapp/in.rs",
            "A\tapp/new/dir/n.txt",
            "A\tapp/notes.txt",
            "D\tapp/out.rs",
            "R100\tapp/old.rs\tapp/renamed.rs",
        ]
    );
    // What lies outside is left as it was, staged halves included.
    assert_eq!(
        git(&repo, &["status", "--porcelain", "--no-renames"])
            .lines()
            .collect::<Vec<_>>(),
        [
            "D  lib/in.rs",
            " M lib/other.rs",
            "A  lib/out.rs",
            "?? top.txt"
        ]
    );

    // Changes outside the folder are not changes the project can commit.
    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert_eq!(status.changed_files, 0);
    let empty = fixture
        .runtime
        .git_diff(thread_id.clone(), DiffScope::Uncommitted)
        .await
        .unwrap();
    assert!(
        empty.files.is_empty() && empty.patch.is_empty(),
        "{empty:?}"
    );
    let nothing = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Nothing here".to_owned(),
                paths: vec![],
            },
            false,
        )
        .await;
    assert_eq!(
        nothing.failure.map(|failure| failure.kind),
        Some(GitFailureKind::NothingToCommit)
    );

    // The branch's commits, seen from the project, are the project's part.
    let branch = fixture
        .runtime
        .git_diff(thread_id.clone(), DiffScope::Branch)
        .await
        .unwrap();
    assert_eq!(branch.against.as_deref(), Some("origin/main"));
    assert_eq!(branch.commits, Some(2), "counted with the files");
    assert_eq!(empty.commits, None);
    assert_eq!(
        listed(&branch),
        [
            (FileChange::Modified, None, "bin.dat"),
            (FileChange::Added, None, "in.rs"),
            (FileChange::Added, None, "new/dir/n.txt"),
            (FileChange::Added, None, "notes.txt"),
            (FileChange::Deleted, None, "out.rs"),
            (FileChange::Renamed, Some("old.rs"), "renamed.rs"),
            (FileChange::Modified, None, "src/lib.rs"),
        ]
    );
}

#[tokio::test]
async fn paths_are_named_from_the_project_at_any_depth() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, _remote) = repository(temp.path());
    git(&repo, &["switch", "-q", "-c", "feature"]);
    write_files(
        &repo,
        &[("a/b/deep.txt", "deep\n"), ("a/shallow.txt", "shallow\n")],
    );
    let deep = repo.join("a/b");

    let from_deep = git::diff(&deep, DiffScope::Uncommitted).await.unwrap();
    assert_eq!(listed(&from_deep), [(FileChange::Added, None, "deep.txt")]);
    assert!(
        from_deep
            .patch
            .starts_with("diff --git a/deep.txt b/deep.txt\n")
    );
    assert_eq!(git::status(&deep).await.unwrap().changed_files, 1);
    // At the top nothing is narrowed or renamed.
    let from_top = git::diff(&repo, DiffScope::Uncommitted).await.unwrap();
    assert_eq!(
        listed(&from_top),
        [
            (FileChange::Added, None, "a/b/deep.txt"),
            (FileChange::Added, None, "a/shallow.txt"),
        ]
    );
    assert_eq!(git::status(&repo).await.unwrap().changed_files, 2);

    let checkout = Checkout {
        cwd: &deep,
        branch: Some("feature"),
    };
    git::commit(checkout, "Add deep", &[], false, None)
        .await
        .unwrap();
    assert_eq!(
        git(&repo, &["show", "--format=", "--name-only", "HEAD"]),
        "a/b/deep.txt"
    );
    assert_eq!(git(&repo, &["status", "--porcelain"]), "?? a/shallow.txt");
    let nothing = git::commit(checkout, "Again", &[], false, None).await;
    assert_eq!(nothing.unwrap_err().kind, GitFailureKind::NothingToCommit);
    let empty = git::diff(&deep, DiffScope::Uncommitted).await.unwrap();
    assert!(empty.files.is_empty() && empty.patch.is_empty() && !empty.truncated);

    // A commit at the top still takes the whole repository.
    let top = Checkout {
        cwd: &repo,
        branch: Some("feature"),
    };
    git::commit(top, "Add shallow", &[], false, None)
        .await
        .unwrap();
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    let branch = git::diff(&deep, DiffScope::Branch).await.unwrap();
    assert_eq!(listed(&branch), [(FileChange::Added, None, "deep.txt")]);
}

#[tokio::test]
async fn a_first_commit_is_told_apart_from_no_commit() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "feature"]);
    git(&repo, &["config", "user.email", "dev@example.com"]);
    git(&repo, &["config", "user.name", "Dev"]);
    let checkout = Checkout {
        cwd: &repo,
        branch: Some("feature"),
    };
    let before = git::head_before_write(&repo).await;
    assert_eq!(before.as_deref(), Some(git::UNBORN_HEAD));

    // Never started: the branch is still unborn, so this is a first commit.
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    let first = git::commit(checkout, "Start", &[], false, before.as_deref())
        .await
        .unwrap();
    assert_eq!(first.commit, git::head(&repo).await);
    // Started before: the commit it made is the result.
    let repeated = git::commit(checkout, "Start", &[], false, before.as_deref())
        .await
        .unwrap();
    assert_eq!(repeated.commit, first.commit);
    assert_eq!(git(&repo, &["rev-list", "--count", "HEAD"]), "1");

    // Someone else's first commit is not this operation's.
    let other = temp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "feature"]);
    git(&other, &["config", "user.email", "dev@example.com"]);
    git(&other, &["config", "user.name", "Dev"]);
    let before = git::head_before_write(&other).await;
    std::fs::write(other.join("mine.txt"), "mine\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-qm", "Mine"]);
    std::fs::write(other.join("ours.txt"), "ours\n").unwrap();
    let ours = git::commit(
        Checkout {
            cwd: &other,
            branch: Some("feature"),
        },
        "Ours",
        &[],
        false,
        before.as_deref(),
    )
    .await
    .unwrap();
    assert_eq!(ours.commit, git::head(&other).await);
    assert_eq!(
        git(&other, &["log", "--format=%s"])
            .lines()
            .collect::<Vec<_>>(),
        ["Ours", "Mine"]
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
    let operation = timeout(Duration::from_secs(20), async {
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
    // A restart after this commit would see HEAD moved from "no commit".
    assert_eq!(operation.head_before.as_deref(), Some(git::UNBORN_HEAD));
    assert_eq!(operation.outcome.unwrap().commit, git::head(&repo).await);
}

#[tokio::test]
async fn status_names_the_pull_request_the_host_has_open_for_the_branch() {
    let mut fixture = fixture().await;
    // The default branch is never a pull request's head.
    let on_main = fixture.thread("main.txt", false).await;
    let status = fixture.runtime.git_status(on_main).await.unwrap();
    assert!(status.on_default_branch);
    assert_eq!(status.host_branch, None);

    let thread_id = fixture.thread("feature.txt", true).await;
    let worktree = fixture.worktree(&thread_id).await;
    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert_eq!(status.host_branch, Some(git::HostBranch::default()));

    let commit = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Add the feature".to_owned(),
                paths: vec![],
            },
            false,
        )
        .await;
    assert_eq!(commit.status, GitOperationStatus::Succeeded, "{commit:?}");
    let opened = fixture
        .run(
            &thread_id,
            GitAction::CreatePullRequest {
                title: "Add the feature".to_owned(),
                body: String::new(),
                draft: false,
            },
            false,
        )
        .await;
    assert_eq!(opened.status, GitOperationStatus::Succeeded, "{opened:?}");
    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert_eq!(
        status.host_branch.and_then(|host| host.open_pull_request),
        Some(pull_request(1))
    );

    // A detached HEAD has no branch to have a pull request.
    git(&worktree, &["checkout", "-q", "--detach"]);
    let status = fixture.runtime.git_status(thread_id).await.unwrap();
    assert_eq!(status.branch, None);
    assert_eq!(status.host_branch, None);
}
