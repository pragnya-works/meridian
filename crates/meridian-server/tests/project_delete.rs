use async_trait::async_trait;
use meridian_core::domain::{InteractionMode, ModelSelection, RunStatus, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput, TerminalRunStatus};
use meridian_provider::{
    ProviderDriver, ProviderError, ProviderEvent, ProviderRegistry, ProviderTurnRequest,
};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::{Store, StoredEvent};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, broadcast};
use tokio::time::{Duration, timeout};

/// Writes the prompt into the turn's workspace, then finishes; or, for a
/// prompt of "hold", waits until released. Records every closed session.
#[derive(Default)]
struct Probe {
    closes: Mutex<HashMap<ThreadId, usize>>,
    progress: Notify,
    release: Notify,
}

impl Probe {
    fn closes(&self, thread_id: &ThreadId) -> usize {
        let closes = self.closes.lock().unwrap();
        closes.get(thread_id).copied().unwrap_or_default()
    }
}

#[async_trait]
impl ProviderDriver for Probe {
    fn instance_id(&self) -> &str {
        "probe"
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let thread_id = request.thread.id.clone();
        let run_id = request.run.id.clone();
        let send = |event| async {
            events
                .send(event)
                .await
                .map_err(|_| ProviderError::EventConsumerStopped)
        };
        send(ProviderEvent::TurnStarted {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        })
        .await?;
        if request.prompt.text == "hold" {
            self.release.notified().await;
        } else {
            let file = Path::new(&request.workspace_root).join("agent.txt");
            tokio::fs::write(file, &request.prompt.text)
                .await
                .map_err(|error| ProviderError::Runtime(error.to_string()))?;
        }
        send(ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        })
        .await
    }

    async fn close_thread(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        *self.closes.lock().unwrap().entry(thread_id).or_default() += 1;
        self.progress.notify_waiters();
        Ok(())
    }
}

async fn wait_until(notify: &Notify, ready: impl Fn() -> bool) {
    timeout(Duration::from_secs(10), async {
        loop {
            let notified = notify.notified();
            if ready() {
                return;
            }
            notified.await;
        }
    })
    .await
    .expect("timed out waiting for the provider");
}

/// File cleanup runs on a blocking worker and reports nothing, so its result
/// is read back from disk until a bounded deadline.
async fn wait_until_removed(path: &Path) {
    timeout(Duration::from_secs(10), async {
        while tokio::fs::try_exists(path).await.unwrap() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} was not removed", path.display()));
}

async fn wait_for_run(
    events: &mut broadcast::Receiver<Vec<StoredEvent>>,
    run_id: &RunId,
    status: RunStatus,
) {
    timeout(Duration::from_secs(10), async {
        loop {
            let batch = events.recv().await.unwrap();
            if batch.iter().any(|stored| {
                matches!(&stored.event.kind, DomainEventKind::RunUpdated { run }
                    if run.id == *run_id && run.status == status)
            }) {
                return;
            }
        }
    })
    .await
    .expect("timed out waiting for the run");
}

/// Runs git in `cwd` as a fixed test identity and returns its output.
async fn git(cwd: &Path, args: &[&str]) -> String {
    let output = tokio::process::Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .current_dir(cwd)
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?}: {stderr}");
    String::from_utf8(output.stdout).unwrap()
}

async fn repository(path: &Path) {
    tokio::fs::create_dir_all(path).await.unwrap();
    git(path, &["init", "-q"]).await;
    tokio::fs::write(path.join("base.txt"), "base")
        .await
        .unwrap();
    git(path, &["add", "base.txt"]).await;
    git(path, &["commit", "-qm", "base"]).await;
}

struct Host {
    temp: tempfile::TempDir,
    workspace: PathBuf,
    probe: Arc<Probe>,
    runtime: Runtime,
    events: broadcast::Receiver<Vec<StoredEvent>>,
}

impl Host {
    async fn open() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("repo");
        repository(&workspace).await;
        let probe = Arc::new(Probe::default());
        let (runtime, events) = Self::start(&temp, &probe).await;
        Self {
            temp,
            workspace,
            probe,
            runtime,
            events,
        }
    }

    async fn start(
        temp: &tempfile::TempDir,
        probe: &Arc<Probe>,
    ) -> (Runtime, broadcast::Receiver<Vec<StoredEvent>>) {
        let store = Store::open(temp.path().join("state.sqlite")).await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(probe.clone());
        let runtime = Runtime::with_workspace(store, providers, temp.path().join("data"), true)
            .await
            .unwrap();
        let events = runtime.subscribe_events();
        (runtime, events)
    }

    fn data(&self) -> PathBuf {
        self.temp.path().join("data")
    }

    async fn project(&self, title: &str) -> ProjectId {
        let project_id = ProjectId::new();
        self.runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: title.to_owned(),
                workspace_root: self.workspace.to_string_lossy().into_owned(),
            })
            .await
            .unwrap();
        project_id
    }

    fn thread_input(
        project_id: &ProjectId,
        title: &str,
        isolated: bool,
        prompt: Option<&str>,
    ) -> CreateThreadInput {
        CreateThreadInput {
            thread_id: ThreadId::new(),
            project_id: project_id.clone(),
            title: title.to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "probe".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: isolated,
            initial_message: prompt.map(|text| MessageInput {
                message_id: MessageId::new(),
                text: text.to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        }
    }

    /// Starts a thread and returns it with its first run.
    async fn thread(
        &mut self,
        project_id: &ProjectId,
        title: &str,
        isolated: bool,
        prompt: &str,
    ) -> (ThreadId, RunId) {
        let input = Self::thread_input(project_id, title, isolated, Some(prompt));
        let thread_id = input.thread_id.clone();
        self.runtime.create_thread(input).await.unwrap();
        let state = self.runtime.load_thread(thread_id.clone()).await.unwrap();
        (thread_id, state.runs[0].id.clone())
    }

    async fn finished(&mut self, project_id: &ProjectId, title: &str, isolated: bool) -> ThreadId {
        let (thread_id, run_id) = self.thread(project_id, title, isolated, title).await;
        wait_for_run(&mut self.events, &run_id, RunStatus::Completed).await;
        thread_id
    }

    async fn thread_ids(&self) -> HashSet<ThreadId> {
        let threads = self.runtime.list_threads().await.unwrap();
        threads.into_iter().map(|thread| thread.id).collect()
    }

    async fn project_ids(&self) -> HashSet<ProjectId> {
        let projects = self.runtime.list_projects().await.unwrap();
        projects.into_iter().map(|project| project.id).collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_project_removes_every_thread_and_its_files_but_not_the_folder() {
    let mut host = Host::open().await;
    let doomed = host.project("Doomed").await;
    let kept = host.project("Kept").await;
    let isolated = host.finished(&doomed, "Isolated work", true).await;
    let archived = host.finished(&doomed, "Old idea", false).await;
    let other = host.finished(&kept, "Other project", false).await;
    host.runtime
        .set_thread_archived(archived.clone(), true)
        .await
        .unwrap();
    let probe = host.probe.clone();
    wait_until(&probe.progress, || probe.closes(&archived) == 1).await;

    let worktree = PathBuf::from(
        host.runtime
            .load_thread(isolated.clone())
            .await
            .unwrap()
            .thread
            .unwrap()
            .worktree_path
            .expect("the isolated thread has a managed worktree"),
    );
    assert!(worktree.starts_with(host.data().join("worktrees")));
    assert_eq!(
        tokio::fs::read_to_string(worktree.join("agent.txt"))
            .await
            .unwrap(),
        "Isolated work",
        "the worktree holds uncommitted agent work"
    );
    let checkpoints = host.data().join("checkpoints").join(doomed.as_str());
    assert!(
        tokio::fs::try_exists(&checkpoints).await.unwrap(),
        "turns captured checkpoints"
    );
    host.runtime
        .open_terminal(meridian_server::terminal::TerminalOpenInput {
            thread_id: isolated.clone(),
            rows: 24,
            cols: 80,
        })
        .await
        .unwrap();
    let keystroke = || meridian_server::terminal::TerminalInput {
        thread_id: isolated.clone(),
        data: "Cg==".to_owned(),
    };
    host.runtime.terminal_input(keystroke()).unwrap();

    let deleted = host.runtime.delete_project(doomed.clone()).await.unwrap();
    assert_eq!(deleted.project_id, doomed);
    assert_eq!(
        deleted.thread_ids.iter().cloned().collect::<HashSet<_>>(),
        HashSet::from([isolated.clone(), archived.clone()])
    );

    let mut announced = HashSet::new();
    timeout(Duration::from_secs(10), async {
        while announced.len() < 2 {
            for stored in host.events.recv().await.unwrap() {
                if stored.event.kind == DomainEventKind::ThreadDeleted {
                    announced.insert(stored.event.thread_id);
                }
            }
        }
    })
    .await
    .expect("every deletion is broadcast");
    assert_eq!(
        announced,
        HashSet::from([isolated.clone(), archived.clone()])
    );
    assert_eq!(host.project_ids().await, HashSet::from([kept.clone()]));
    assert_eq!(host.thread_ids().await, HashSet::from([other.clone()]));
    for thread_id in [&isolated, &archived] {
        assert_eq!(
            host.runtime.load_thread(thread_id.clone()).await.unwrap(),
            Default::default()
        );
    }

    // The open thread's session is released; the archived one was already.
    wait_until(&probe.progress, || probe.closes(&isolated) == 1).await;
    assert_eq!(probe.closes(&archived), 1);
    assert_eq!(probe.closes(&other), 0);
    wait_until_removed(&worktree).await;
    wait_until_removed(&checkpoints).await;
    assert!(
        host.runtime.terminal_input(keystroke()).is_err(),
        "the deleted thread's shell is closed"
    );

    // The project folder and the thread's commits are the user's.
    assert_eq!(
        tokio::fs::read_to_string(host.workspace.join("base.txt"))
            .await
            .unwrap(),
        "base"
    );
    let branch = format!("meridian/{isolated}");
    assert!(
        git(&host.workspace, &["branch", "--list", &branch])
            .await
            .contains(&branch),
        "the worktree's branch stays"
    );
    assert!(
        tokio::fs::try_exists(host.data().join("checkpoints").join(kept.as_str()))
            .await
            .unwrap(),
        "the other project keeps its history"
    );

    let late = Host::thread_input(&doomed, "Late", false, None);
    let refused = host.runtime.create_thread(late).await.unwrap_err();
    assert_eq!(refused.to_string(), "project does not exist");
    let again = host
        .runtime
        .delete_project(doomed.clone())
        .await
        .unwrap_err();
    assert_eq!(again.to_string(), "project does not exist");

    // The deletion is durable.
    drop(host.runtime);
    let (runtime, _) = Host::start(&host.temp, &host.probe).await;
    host.runtime = runtime;
    assert_eq!(host.project_ids().await, HashSet::from([kept]));
    assert_eq!(host.thread_ids().await, HashSet::from([other]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_working_thread_keeps_the_whole_project_until_it_finishes() {
    let mut host = Host::open().await;
    let project = host.project("Busy").await;
    let idle = host.finished(&project, "Idle thread", false).await;
    let (busy, run_id) = host.thread(&project, "Busy thread", false, "hold").await;
    wait_for_run(&mut host.events, &run_id, RunStatus::Running).await;

    let refused = host
        .runtime
        .delete_project(project.clone())
        .await
        .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "“Busy thread” keeps the project from being deleted: \
         thread has an active run; interrupt it first"
    );
    assert_eq!(host.project_ids().await, HashSet::from([project.clone()]));
    assert_eq!(
        host.thread_ids().await,
        HashSet::from([idle.clone(), busy.clone()])
    );
    let probe = host.probe.clone();
    assert_eq!(probe.closes(&idle), 0, "a refused delete has no effects");
    assert!(
        host.runtime
            .load_thread(idle.clone())
            .await
            .unwrap()
            .thread
            .is_some()
    );

    probe.release.notify_one();
    wait_for_run(&mut host.events, &run_id, RunStatus::Completed).await;
    let deleted = host.runtime.delete_project(project).await.unwrap();
    assert_eq!(deleted.thread_ids.len(), 2);
    assert!(host.project_ids().await.is_empty());
    assert!(host.thread_ids().await.is_empty());
}

#[tokio::test]
async fn an_empty_project_and_an_unknown_one() {
    let host = Host::open().await;
    let project = host.project("Empty").await;
    let deleted = host.runtime.delete_project(project).await.unwrap();
    assert!(deleted.thread_ids.is_empty());
    assert!(host.project_ids().await.is_empty());
    let unknown = host.runtime.delete_project(ProjectId::new()).await;
    assert_eq!(unknown.unwrap_err().to_string(), "project does not exist");
}
