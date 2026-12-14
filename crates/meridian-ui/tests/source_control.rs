//! The desktop's source-control flow against a real server, real Git
//! repositories and a bare remote: review, draft, commit, push, open a pull
//! request, and see a rejected push as durable state.

#[path = "support/sidebar.rs"]
mod sidebar;
mod support;

#[path = "support/git.rs"]
mod git_support;

use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use git_support::git;
use meridian_core::domain::{InteractionMode, ModelSelection, RunStatus, RuntimeMode};
use meridian_core::git::{GitFailure, GitOperationStatus, PullRequestRef};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{MessageInput, TerminalRunStatus};
use meridian_provider::{
    IsolatedPrompt, ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError,
    ProviderEvent, ProviderRegistry, ProviderTurnRequest, ReplayProvider,
};
use meridian_server::hosting::{
    HostAdapter, HostCapabilities, Hosting, HostingInfo, PullRequestRequest,
};
use meridian_server::transport::{TransportConfig, TransportHandle, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::UiClient;
use meridian_ui::model::AppModel;
use meridian_ui::shell::Shell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Writes the file its prompt names into the thread's checkout. Drafts
/// come from the replay provider.
struct WritingAgent;

#[async_trait::async_trait]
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
        let cwd = request
            .thread
            .worktree_path
            .clone()
            .unwrap_or(request.workspace_root.clone());
        std::fs::write(Path::new(&cwd).join(&request.prompt.text), "agent work\n")
            .map_err(|error| ProviderError::Runtime(error.to_string()))?;
        events
            .send(ProviderEvent::TurnFinished {
                thread_id: request.thread.id,
                run_id: request.run.id,
                status: TerminalRunStatus::Completed,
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

/// Head, base, title, body and draft of an opened pull request.
type Opened = (String, String, String, String, bool);

#[derive(Default)]
struct RecordingHost {
    opened: Mutex<Vec<Opened>>,
    /// Refuses the next pull request with this failure.
    refuse_next: Mutex<Option<GitFailure>>,
    /// The pull requests open on the host by head branch, wherever they
    /// were opened.
    open: Mutex<Vec<(String, PullRequestRef)>>,
    /// Lookups fail, as with no network or a signed-out CLI.
    unreachable: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl HostAdapter for RecordingHost {
    fn info(&self) -> HostingInfo {
        HostingInfo {
            name: "GitHub".to_owned(),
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
    ) -> Result<Option<PullRequestRef>, GitFailure> {
        if self.unreachable.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(GitFailure::new(
                meridian_core::git::GitFailureKind::Network,
                "offline",
            ));
        }
        Ok(self
            .open
            .lock()
            .unwrap()
            .iter()
            .find(|(open_head, _)| open_head == head)
            .map(|(_, pull_request)| pull_request.clone()))
    }

    async fn create_pull_request(
        &self,
        _cwd: &Path,
        _remote_url: &str,
        request: &PullRequestRequest<'_>,
    ) -> Result<PullRequestRef, GitFailure> {
        if let Some(failure) = self.refuse_next.lock().unwrap().take() {
            return Err(failure);
        }
        let mut opened = self.opened.lock().unwrap();
        opened.push((
            request.head.to_owned(),
            request.base.to_owned(),
            request.title.to_owned(),
            request.body.to_owned(),
            request.draft,
        ));
        let pull_request = PullRequestRef {
            number: 41 + opened.len() as u64,
            url: format!("https://github.com/o/r/pull/{}", 41 + opened.len()),
        };
        self.open
            .lock()
            .unwrap()
            .push((request.head.to_owned(), pull_request.clone()));
        Ok(pull_request)
    }
}

/// The value of the text input that currently starts with `prefix`.
fn input_value(desktop: &Desktop, prefix: &str) -> Option<String> {
    desktop
        .window
        .query_all_by_role(Role::TextInput)
        .filter_map(|node| node.value())
        .find(|value| value.starts_with(prefix))
}

const THREAD_TITLE: &str = "Ship the feature";

struct Desktop {
    window: egui_kittest::Harness<'static, Shell>,
    client: UiClient,
}

impl Desktop {
    fn draw(&mut self) {
        self.window.run_steps(3);
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    /// Applies client updates until the drawn window satisfies `until`.
    fn wait_until(&mut self, reason: &str, until: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        self.draw();
        while !until(self) {
            let update = self
                .client
                .updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out waiting for {reason}; errors: {:?}",
                        self.window.state().model.errors
                    )
                });
            self.window.state_mut().apply(update);
            self.draw();
        }
    }

    fn wait(&mut self, reason: &str, until: impl Fn(&AppModel) -> bool) {
        self.wait_until(reason, |desktop| until(&desktop.window.state().model));
    }

    fn has(&self, role: Role, label: &str) -> bool {
        self.window
            .query_all_by_role(role)
            .any(|node| node.accesskit_node().label().as_deref() == Some(label))
    }

    fn shows(&self, text: &str) -> bool {
        self.window
            .query_all_by_label_contains(text)
            .next()
            .is_some()
    }

    fn open_thread(&mut self, id: &ThreadId) {
        self.wait_until("the thread button in the sidebar", |desktop| {
            sidebar::has_thread(&desktop.window.state().model, id)
                && desktop.has(Role::Button, THREAD_TITLE)
        });
        self.click(Role::Button, THREAD_TITLE);
    }

    fn click(&mut self, role: Role, label: &str) {
        self.window.get_by_role_and_label(role, label).click();
        self.draw();
    }

    fn enabled(&self, label: &str) -> bool {
        self.window.query_all_by_role(Role::Button).any(|node| {
            node.accesskit_node().label().as_deref() == Some(label)
                && !node.accesskit_node().is_disabled()
        })
    }

    /// The newest git operation once it settled.
    fn settled(&mut self, reason: &str, count: usize) -> meridian_core::git::GitOperation {
        self.wait(reason, |model| {
            model.thread.as_ref().is_some_and(|state| {
                state.git_operations.len() == count
                    && state.git_operations[count - 1].status.is_terminal()
            })
        });
        self.window
            .state()
            .model
            .thread
            .as_ref()
            .unwrap()
            .git_operations[count - 1]
            .clone()
    }
}

struct Fixture {
    temp: tempfile::TempDir,
    repo: PathBuf,
    remote: PathBuf,
    runtime: tokio::runtime::Runtime,
    server: TransportHandle,
    host: Arc<RecordingHost>,
    desktop: Desktop,
    thread_id: ThreadId,
}

fn fixture() -> Fixture {
    fixture_isolated(true)
}

fn fixture_isolated(isolated: bool) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let remote = temp.path().join("remote.git");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(
        temp.path(),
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

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let host = Arc::new(RecordingHost::default());
    let thread_id = ThreadId::new();
    let (orchestration, server) = runtime.block_on(async {
        let store = Store::open(temp.path().join("state.sqlite")).await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(WritingAgent));
        let orchestration = Runtime::with_workspace_and_hosting(
            store,
            providers,
            temp.path().join("data"),
            false,
            Hosting::new(vec![host.clone()]),
        )
        .await
        .unwrap();
        let project_id = ProjectId::new();
        orchestration
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Repo".to_owned(),
                workspace_root: repo.to_string_lossy().into_owned(),
            })
            .await
            .unwrap();
        orchestration
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: THREAD_TITLE.to_owned(),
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
                    text: "feature.txt".to_owned(),
                    attachments: vec![],
                    output_schema: None,
                }),
            })
            .await
            .unwrap();
        let server = serve(
            orchestration.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("git-test-token".to_owned()),
            },
        )
        .await
        .unwrap();
        (orchestration, server)
    });
    drop(orchestration);
    let url = format!("http://{}", server.local_addr());
    let mut desktop = Desktop {
        window: egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .build_ui_state(|ui, shell| shell.ui(ui), Shell::default()),
        client: UiClient::connect(url, "git-test-token".to_owned(), Arc::new(|| {})),
    };
    desktop.open_thread(&thread_id);
    desktop.wait("the agent's finished turn", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state
                .thread
                .as_ref()
                .is_some_and(|thread| thread.id == thread_id)
                && state
                    .runs
                    .first()
                    .is_some_and(|run| run.status == RunStatus::Completed)
        })
    });
    Fixture {
        temp,
        repo,
        remote,
        runtime,
        server,
        host,
        desktop,
        thread_id,
    }
}

#[test]
fn sidebar_readiness_matches_the_rendered_row_in_both_reply_orders() {
    use meridian_ui::client::ClientUpdate;

    for threads_first in [true, false] {
        let (_, project, thread) = support::shell_with_thread(THREAD_TITLE);
        let mut window = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .build_ui_state(|ui, shell| shell.ui(ui), Shell::default());
        window.state_mut().apply(ClientUpdate::Connected);
        window
            .state_mut()
            .apply(ClientUpdate::Projects(vec![support::project()]));
        let mut replies = [
            ClientUpdate::Threads(vec![thread.clone()]),
            ClientUpdate::Projects(vec![project]),
        ];
        if !threads_first {
            replies.reverse();
        }
        for (index, update) in replies.into_iter().enumerate() {
            window.state_mut().apply(update);
            window.run_steps(3);
            let rendered = window
                .query_by_role_and_label(Role::Button, &thread.title)
                .is_some();
            assert_eq!(rendered, index == 1);
            assert_eq!(
                sidebar::has_thread(&window.state().model, &thread.id),
                rendered
            );
        }
    }
}

#[test]
fn a_worktree_thread_ships_from_review_to_pull_request_in_the_desktop() {
    let Fixture {
        temp: _temp,
        repo,
        remote,
        runtime,
        server,
        host,
        mut desktop,
        thread_id,
    } = fixture();
    let branch = format!("meridian/{thread_id}");

    desktop.click(Role::Button, "Changed files");
    desktop.wait_until("the uncommitted count", |desktop| {
        desktop.has(Role::Tab, "Uncommitted, 1 file")
    });
    // The turn view is unchanged: the turn list stays the default source.
    assert!(desktop.has(Role::Tab, "Turns"));
    assert!(
        desktop.shows(&branch),
        "the header names the thread's branch"
    );
    desktop.click(Role::Tab, "Uncommitted, 1 file");
    desktop.wait_until("the uncommitted file", |desktop| {
        desktop.has(Role::CheckBox, "Include feature.txt")
    });
    assert!(
        !desktop.enabled("Commit 1 file"),
        "a commit needs a message"
    );

    desktop.click(Role::Button, "Draft");
    desktop.wait_until("the drafted message", |desktop| {
        desktop
            .window
            .get_by_role_and_label(Role::MultilineTextInput, "Commit message")
            .value()
            .is_some_and(|value| value.starts_with("Update feature.txt"))
    });
    assert!(desktop.enabled("Commit 1 file"));

    desktop.click(Role::Button, "Commit 1 file");
    let commit = desktop.settled("the commit", 1);
    assert_eq!(commit.status, GitOperationStatus::Succeeded, "{commit:?}");
    let sha = git(&repo, &["rev-parse", &format!("refs/heads/{branch}")]);
    assert_eq!(
        commit.outcome.unwrap().commit.as_deref(),
        Some(sha.as_str())
    );
    assert!(
        git(&repo, &["log", "-1", "--format=%B", &sha]).starts_with("Update feature.txt"),
        "the drafted message is the commit's"
    );
    desktop.wait_until("a clean working tree", |desktop| {
        desktop.shows("Working tree clean") && desktop.has(Role::Tab, "Branch, 1 file")
    });
    assert!(desktop.shows(&format!("Committed {}", &sha[..7])));

    desktop.click(Role::Tab, "Branch, 1 file");
    desktop.wait_until("the branch comparison", |desktop| {
        desktop.shows("1 commit ahead of origin/main")
    });
    desktop.click(Role::Button, "feature.txt");
    desktop.wait_until("the branch diff of the file", |desktop| {
        desktop.shows("Branch · vs origin/main")
    });
    desktop.click(Role::Button, "Back to changed files");

    assert!(desktop.enabled("Push"));
    desktop.click(Role::Button, "Push");
    let push = desktop.settled("the push", 2);
    assert_eq!(push.status, GitOperationStatus::Succeeded, "{push:?}");
    assert_eq!(
        git(&remote, &["rev-parse", &format!("refs/heads/{branch}")]),
        sha
    );
    // The header names the branch; the sync line names only its remote.
    desktop.wait_until("the synced upstream", |desktop| {
        desktop.shows("Up to date with origin")
    });
    assert!(!desktop.shows(&format!("Up to date with origin/{branch}")));
    assert!(!desktop.enabled("Push"), "nothing is left to push");

    desktop.click(Role::Button, "Pull request");
    desktop.wait_until("the drafted pull request", |desktop| {
        desktop.shows("Open a pull request") && desktop.enabled("Create pull request")
    });
    desktop.click(Role::Button, "Create pull request");
    let opened = desktop.settled("the pull request", 3);
    assert_eq!(opened.status, GitOperationStatus::Succeeded, "{opened:?}");
    assert_eq!(
        host.opened.lock().unwrap().as_slice(),
        [(
            branch.clone(),
            "main".to_owned(),
            "Update feature.txt".to_owned(),
            "Replay draft covering 1 files.".to_owned(),
            false
        )]
    );
    desktop.wait_until("the pull request link", |desktop| {
        desktop.has(Role::Button, "#42") && desktop.shows("Pull request #42 is open")
    });
    // The project's own checkout was never written.
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn a_rejected_push_stays_on_screen_with_what_to_do_next() {
    let Fixture {
        temp,
        repo,
        remote,
        runtime,
        server,
        mut desktop,
        thread_id,
        ..
    } = fixture();
    let branch = format!("meridian/{thread_id}");
    desktop.click(Role::Button, "Changed files");
    desktop.wait_until("the uncommitted count", |desktop| {
        desktop.has(Role::Tab, "Uncommitted, 1 file")
    });
    desktop.click(Role::Tab, "Uncommitted, 1 file");
    desktop.wait_until("the commit message box", |desktop| {
        desktop.has(Role::MultilineTextInput, "Commit message")
    });
    let editor = desktop
        .window
        .get_by_role_and_label(Role::MultilineTextInput, "Commit message");
    editor.click();
    editor.type_text("Add the feature");
    desktop.draw();
    desktop.click(Role::Button, "Commit 1 file");
    assert_eq!(
        desktop.settled("the commit", 1).status,
        GitOperationStatus::Succeeded
    );
    desktop.wait_until("the push button", |desktop| desktop.enabled("Push"));
    desktop.click(Role::Button, "Push");
    assert_eq!(
        desktop.settled("the push", 2).status,
        GitOperationStatus::Succeeded
    );

    // Someone else pushes to the branch, then the thread commits again.
    let other = temp.path().join("other");
    git(
        temp.path(),
        &[
            "clone",
            "-q",
            "-b",
            &branch,
            remote.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    git(&other, &["config", "user.email", "o@example.com"]);
    git(&other, &["config", "user.name", "Other"]);
    std::fs::write(other.join("theirs.txt"), "theirs\n").unwrap();
    git(&other, &["add", "theirs.txt"]);
    git(&other, &["commit", "-qm", "Theirs"]);
    git(&other, &["push", "-q"]);
    let worktree = PathBuf::from(
        desktop
            .window
            .state()
            .model
            .thread
            .as_ref()
            .and_then(|state| state.thread.as_ref()?.worktree_path.clone())
            .unwrap(),
    );
    std::fs::write(worktree.join("mine.txt"), "mine\n").unwrap();
    desktop.click(Role::Button, "Reread the checkout");
    desktop.wait_until("the new file", |desktop| {
        desktop.has(Role::CheckBox, "Include mine.txt")
    });
    let editor = desktop
        .window
        .get_by_role_and_label(Role::MultilineTextInput, "Commit message");
    editor.click();
    editor.type_text("Add mine");
    desktop.draw();
    desktop.click(Role::Button, "Commit 1 file");
    assert_eq!(
        desktop.settled("the second commit", 3).status,
        GitOperationStatus::Succeeded
    );
    desktop.wait_until("one commit to push", |desktop| desktop.enabled("Push 1"));
    desktop.click(Role::Button, "Push 1");
    let rejected = desktop.settled("the rejected push", 4);
    assert_eq!(rejected.status, GitOperationStatus::Failed);
    desktop.wait_until("the failure card", |desktop| {
        desktop.shows("The remote branch moved ahead") && desktop.shows("Pull or rebase")
    });

    // The failure is durable: a fresh window on the same server shows it.
    let url = format!("http://{}", server.local_addr());
    let mut fresh = Desktop {
        window: egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .build_ui_state(|ui, shell| shell.ui(ui), Shell::default()),
        client: UiClient::connect(url, "git-test-token".to_owned(), Arc::new(|| {})),
    };
    fresh.open_thread(&thread_id);
    fresh.wait("the thread state", |model| {
        model
            .thread
            .as_ref()
            .is_some_and(|state| state.git_operations.len() == 4)
    });
    fresh.click(Role::Button, "Changed files");
    fresh.wait_until("the durable failure", |desktop| {
        desktop.shows("The remote branch moved ahead")
    });
    // Dismissing hides it; nothing was forced onto the remote.
    fresh.click(Role::Button, "Dismiss");
    assert!(!fresh.shows("The remote branch moved ahead"));
    assert_eq!(
        git(&remote, &["rev-parse", &format!("refs/heads/{branch}")]),
        git(&other, &["rev-parse", "HEAD"])
    );
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");

    drop(fresh);
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn a_commit_on_the_default_branch_asks_first_in_the_desktop() {
    let Fixture {
        temp: _temp,
        repo,
        remote: _remote,
        runtime,
        server,
        host: _host,
        mut desktop,
        thread_id: _,
    } = fixture_isolated(false);

    desktop.click(Role::Button, "Changed files");
    desktop.wait_until("the uncommitted count", |desktop| {
        desktop.has(Role::Tab, "Uncommitted, 1 file")
    });
    desktop.click(Role::Tab, "Uncommitted, 1 file");
    desktop.wait_until("the uncommitted file", |desktop| {
        desktop.has(Role::CheckBox, "Include feature.txt")
    });
    // The thread works in the project's own checkout, which is on main.
    let editor = desktop
        .window
        .get_by_role_and_label(Role::MultilineTextInput, "Commit message");
    editor.click();
    editor.type_text("Add the feature directly");
    desktop.click(Role::Button, "Commit 1 file");
    desktop.wait_until("the confirmation", |desktop| {
        desktop.has(Role::Button, "Commit to main")
    });

    // Cancelling starts nothing.
    desktop.click(Role::Button, "Cancel");
    desktop.window.run_steps(2);
    assert!(
        desktop
            .window
            .state()
            .model
            .thread
            .as_ref()
            .is_some_and(|state| { state.git_operations.is_empty() }),
        "a cancelled confirmation starts no operation"
    );
    assert!(
        desktop.enabled("Commit 1 file"),
        "the composer stays as it was"
    );

    // Confirming runs the write on the default branch.
    desktop.click(Role::Button, "Commit 1 file");
    desktop.wait_until("the confirmation again", |desktop| {
        desktop.has(Role::Button, "Commit to main")
    });
    desktop.click(Role::Button, "Commit to main");
    let operation = desktop.settled("the commit", 1);
    assert_eq!(
        operation.status,
        GitOperationStatus::Succeeded,
        "{operation:?}"
    );
    let head = git(&repo, &["rev-parse", "main"]);
    assert_eq!(
        operation.outcome.unwrap().commit.as_deref(),
        Some(head.as_str()),
        "the commit landed on main itself"
    );
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%B", "main"]),
        "Add the feature directly"
    );

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn a_pull_request_that_failed_reopens_with_what_was_sent() {
    let Fixture {
        temp: _temp,
        repo: _repo,
        remote: _remote,
        runtime,
        server,
        host,
        mut desktop,
        thread_id,
    } = fixture();
    let branch = format!("meridian/{thread_id}");
    desktop.click(Role::Button, "Changed files");
    desktop.wait_until("the uncommitted count", |desktop| {
        desktop.has(Role::Tab, "Uncommitted, 1 file")
    });
    desktop.click(Role::Tab, "Uncommitted, 1 file");
    desktop.wait_until("the commit message box", |desktop| {
        desktop.has(Role::MultilineTextInput, "Commit message")
    });
    let editor = desktop
        .window
        .get_by_role_and_label(Role::MultilineTextInput, "Commit message");
    editor.click();
    editor.type_text("Add the feature");
    desktop.draw();
    desktop.click(Role::Button, "Commit 1 file");
    assert_eq!(
        desktop.settled("the commit", 1).status,
        GitOperationStatus::Succeeded
    );

    *host.refuse_next.lock().unwrap() = Some(GitFailure::new(
        meridian_core::git::GitFailureKind::Other,
        "Validation failed: a pull request needs a reviewer.",
    ));
    desktop.wait_until("the pull request action", |desktop| {
        desktop.enabled("Pull request")
    });
    desktop.click(Role::Button, "Pull request");
    desktop.wait_until("the drafted pull request", |desktop| {
        desktop.enabled("Create pull request")
    });
    // The user rewords the title and opens it as a draft.
    let title = desktop
        .window
        .query_all_by_role(Role::TextInput)
        .find(|node| node.value().as_deref() == Some("Update feature.txt"))
        .unwrap();
    title.focus();
    desktop.window.key_press(egui::Key::End);
    title.type_text(" for review");
    desktop.draw();
    desktop.click(Role::CheckBox, "Open as a draft pull request");
    desktop.click(Role::Button, "Create pull request");
    let refused = desktop.settled("the refused pull request", 2);
    assert_eq!(refused.status, GitOperationStatus::Failed, "{refused:?}");
    desktop.wait_until("the failure card", |desktop| {
        desktop.shows("Couldn’t open the pull request")
            && desktop.shows("a pull request needs a reviewer")
    });
    assert!(
        !desktop.has(Role::Button, "Create pull request"),
        "the dialog stays closed until the user opens it"
    );

    // The host refused the content, so the card offers the form back
    // rather than sending it again unchanged.
    assert!(!desktop.has(Role::Button, "Try again"));
    desktop.click(Role::Button, "Edit and try again");
    desktop.wait_until("the restored pull request", |desktop| {
        desktop.enabled("Create pull request")
    });
    assert_eq!(
        input_value(&desktop, "Update feature.txt").as_deref(),
        Some("Update feature.txt for review")
    );
    assert!(desktop.shows("Kept from the attempt that failed"));
    desktop.click(Role::Button, "Create pull request");
    let opened = desktop.settled("the pull request", 3);
    assert_eq!(opened.status, GitOperationStatus::Succeeded, "{opened:?}");
    assert_eq!(
        host.opened.lock().unwrap().as_slice(),
        [(
            branch,
            "main".to_owned(),
            "Update feature.txt for review".to_owned(),
            "Replay draft covering 1 files.".to_owned(),
            true
        )]
    );

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn new_commits_after_a_pull_request_can_open_another() {
    let Fixture {
        temp: _temp,
        repo: _repo,
        remote: _remote,
        runtime,
        server,
        host,
        mut desktop,
        thread_id: _,
    } = fixture();
    desktop.click(Role::Button, "Changed files");
    desktop.wait_until("the uncommitted count", |desktop| {
        desktop.has(Role::Tab, "Uncommitted, 1 file")
    });
    desktop.click(Role::Tab, "Uncommitted, 1 file");
    desktop.wait_until("the commit message box", |desktop| {
        desktop.has(Role::MultilineTextInput, "Commit message")
    });
    let commit = |desktop: &mut Desktop, message: &str, count: usize| {
        let editor = desktop
            .window
            .get_by_role_and_label(Role::MultilineTextInput, "Commit message");
        editor.click();
        editor.type_text(message);
        desktop.draw();
        desktop.click(Role::Button, "Commit 1 file");
        assert_eq!(
            desktop.settled("the commit", count).status,
            GitOperationStatus::Succeeded
        );
    };
    commit(&mut desktop, "Add the feature", 1);
    desktop.wait_until("the pull request action", |desktop| {
        desktop.enabled("Pull request")
    });
    desktop.click(Role::Button, "Pull request");
    desktop.wait_until("the drafted pull request", |desktop| {
        desktop.enabled("Create pull request")
    });
    desktop.click(Role::Button, "Create pull request");
    assert_eq!(
        desktop.settled("the pull request", 2).status,
        GitOperationStatus::Succeeded
    );
    // Everything on the branch is in it: the link alone.
    desktop.wait_until("the pull request link", |desktop| {
        desktop.has(Role::Button, "#42")
    });
    assert!(!desktop.has(Role::Button, "Pull request"));

    // The host merged it; the thread keeps working on the branch.
    host.open.lock().unwrap().clear();
    let worktree = PathBuf::from(
        desktop
            .window
            .state()
            .model
            .thread
            .as_ref()
            .and_then(|state| state.thread.as_ref()?.worktree_path.clone())
            .unwrap(),
    );
    // A follow-up committed from a terminal, so the pull request's card
    // is still the newest one on screen.
    std::fs::write(worktree.join("follow_up.txt"), "more\n").unwrap();
    git(&worktree, &["add", "follow_up.txt"]);
    git(&worktree, &["commit", "-qm", "Follow up"]);
    desktop.click(Role::Button, "Reread the checkout");
    // The host says nothing is open now: the merged link goes, and a new
    // pull request is the next step.
    desktop.wait_until("the action without the merged link", |desktop| {
        desktop.enabled("Pull request") && !desktop.has(Role::Button, "#42")
    });
    // Past the commits it was opened with, the card no longer claims the
    // host still has it open.
    desktop.wait_until("the past-tense card", |desktop| {
        desktop.shows("Opened pull request #42")
    });
    assert!(!desktop.shows("Pull request #42 is open"));
    desktop.click(Role::Button, "Pull request");
    desktop.wait_until("the drafted pull request", |desktop| {
        desktop.enabled("Create pull request")
    });
    desktop.click(Role::Button, "Create pull request");
    assert_eq!(
        desktop.settled("the second pull request", 3).status,
        GitOperationStatus::Succeeded
    );
    assert_eq!(host.opened.lock().unwrap().len(), 2);
    desktop.wait_until("the new link alone", |desktop| {
        desktop.has(Role::Button, "#43")
            && !desktop.has(Role::Button, "#42")
            && !desktop.has(Role::Button, "Pull request")
    });

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

/// Commits the agent's file from the Uncommitted tab.
fn commit_agent_file(desktop: &mut Desktop) {
    desktop.click(Role::Button, "Changed files");
    desktop.wait_until("the uncommitted count", |desktop| {
        desktop.has(Role::Tab, "Uncommitted, 1 file")
    });
    desktop.click(Role::Tab, "Uncommitted, 1 file");
    desktop.wait_until("the commit message box", |desktop| {
        desktop.has(Role::MultilineTextInput, "Commit message")
    });
    let editor = desktop
        .window
        .get_by_role_and_label(Role::MultilineTextInput, "Commit message");
    editor.click();
    editor.type_text("Add the feature");
    desktop.draw();
    desktop.click(Role::Button, "Commit 1 file");
    assert_eq!(
        desktop.settled("the commit", 1).status,
        GitOperationStatus::Succeeded
    );
}

#[test]
fn a_pull_request_opened_outside_meridian_is_shown_instead_of_offering_another() {
    let Fixture {
        temp: _temp,
        repo: _repo,
        remote: _remote,
        runtime,
        server,
        host,
        mut desktop,
        thread_id,
    } = fixture();
    // The agent, another thread or the browser opened one for this branch.
    host.open.lock().unwrap().push((
        format!("meridian/{thread_id}"),
        PullRequestRef {
            number: 10,
            url: "https://github.com/o/r/pull/10".to_owned(),
        },
    ));
    commit_agent_file(&mut desktop);
    desktop.wait_until("the host's pull request link", |desktop| {
        desktop.has(Role::Button, "#10")
    });
    assert!(
        !desktop.has(Role::Button, "Pull request"),
        "the open pull request takes the branch's new commits"
    );
    assert!(desktop.enabled("Push"), "pushing updates the pull request");
    assert!(host.opened.lock().unwrap().is_empty());

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn an_unreachable_host_still_offers_a_pull_request() {
    let Fixture {
        temp: _temp,
        repo: _repo,
        remote: _remote,
        runtime,
        server,
        host,
        mut desktop,
        thread_id: _,
    } = fixture();
    host.unreachable
        .store(true, std::sync::atomic::Ordering::SeqCst);
    commit_agent_file(&mut desktop);
    desktop.wait_until("the pull request action", |desktop| {
        desktop.enabled("Pull request")
    });

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}
