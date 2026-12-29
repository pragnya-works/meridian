use super::git_support::git;
use super::sidebar;
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{InteractionMode, ModelSelection, RunStatus, RuntimeMode};
use meridian_core::git::{GitFailure, PullRequestRef};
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

type Opened = (String, String, String, String, bool);

#[derive(Default)]
pub(super) struct RecordingHost {
    pub(super) opened: Mutex<Vec<Opened>>,
    pub(super) refuse_next: Mutex<Option<GitFailure>>,
    pub(super) open: Mutex<Vec<(String, PullRequestRef)>>,
    pub(super) unreachable: std::sync::atomic::AtomicBool,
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

pub(super) fn input_value(desktop: &Desktop, prefix: &str) -> Option<String> {
    desktop
        .window
        .query_all_by_role(Role::TextInput)
        .filter_map(|node| node.value())
        .find(|value| value.starts_with(prefix))
}

pub(super) const THREAD_TITLE: &str = "Ship the feature";

pub(super) struct Desktop {
    pub(super) window: egui_kittest::Harness<'static, Shell>,
    pub(super) client: UiClient,
}

impl Desktop {
    pub(super) fn draw(&mut self) {
        self.window.run_steps(3);
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    pub(super) fn wait_until(&mut self, reason: &str, until: impl Fn(&Self) -> bool) {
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

    pub(super) fn wait(&mut self, reason: &str, until: impl Fn(&AppModel) -> bool) {
        self.wait_until(reason, |desktop| until(&desktop.window.state().model));
    }

    pub(super) fn has(&self, role: Role, label: &str) -> bool {
        self.window
            .query_all_by_role(role)
            .any(|node| node.accesskit_node().label().as_deref() == Some(label))
    }

    pub(super) fn shows(&self, text: &str) -> bool {
        self.window
            .query_all_by_label_contains(text)
            .next()
            .is_some()
    }

    pub(super) fn paints(&self, wanted: &str) -> bool {
        self.window.output().shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.job.text == wanted)
        })
    }

    pub(super) fn open_thread(&mut self, id: &ThreadId) {
        self.wait_until("the thread button in the sidebar", |desktop| {
            sidebar::has_thread(&desktop.window.state().model, id)
                && desktop.has(Role::Button, THREAD_TITLE)
        });
        self.click(Role::Button, THREAD_TITLE);
    }

    pub(super) fn click(&mut self, role: Role, label: &str) {
        self.window.get_by_role_and_label(role, label).click();
        self.draw();
    }

    pub(super) fn open_scope(&mut self, item: &str) {
        self.click(Role::Button, "Changes shown");
        self.wait_until(item, |desktop| desktop.has(Role::Button, item));
    }

    pub(super) fn pick_scope(&mut self, item: &str) {
        self.open_scope(item);
        self.click(Role::Button, item);
    }

    pub(super) fn enabled(&self, label: &str) -> bool {
        self.window.query_all_by_role(Role::Button).any(|node| {
            node.accesskit_node().label().as_deref() == Some(label)
                && !node.accesskit_node().is_disabled()
        })
    }

    pub(super) fn settled(
        &mut self,
        reason: &str,
        count: usize,
    ) -> meridian_core::git::GitOperation {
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

pub(super) struct Fixture {
    pub(super) temp: tempfile::TempDir,
    pub(super) repo: PathBuf,
    pub(super) remote: PathBuf,
    pub(super) runtime: tokio::runtime::Runtime,
    pub(super) server: TransportHandle,
    pub(super) host: Arc<RecordingHost>,
    pub(super) desktop: Desktop,
    pub(super) thread_id: ThreadId,
}

pub(super) fn fixture() -> Fixture {
    fixture_isolated(true)
}

pub(super) fn fixture_isolated(isolated: bool) -> Fixture {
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
