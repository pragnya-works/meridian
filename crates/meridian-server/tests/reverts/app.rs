use super::settled;
use async_trait::async_trait;
use chrono::Utc;
use meridian_core::domain::{
    Checkpoint, CheckpointStatus, InteractionMode, ModelSelection, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CheckpointId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{OrchestrationCommand, Orchestrator, TerminalRunStatus};
use meridian_core::revert::RevertPreview;
use meridian_provider::{
    ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent,
    ProviderRegistry, ProviderTurnRequest,
};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime};
use meridian_store::Store;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::fs;
use tokio::sync::Notify;
use tokio::time::{Duration, timeout};

#[derive(Default)]
pub(super) struct ScriptedAgent {
    pub(super) cursors: AtomicBool,
    pub(super) told: Mutex<Vec<Option<String>>>,
    pub(super) working: Notify,
    pub(super) release: Notify,
    pub(super) forks: Mutex<Vec<Option<meridian_core::handoff::SessionFork>>>,
    pub(super) resumed: Mutex<Vec<Option<String>>>,
    pub(super) closed: Mutex<Vec<ThreadId>>,
    pub(super) on_close: Notify,
}

#[async_trait]
impl ProviderDriver for ScriptedAgent {
    fn instance_id(&self) -> &str {
        "scripted"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "scripted".into(),
            display_name: "Scripted".into(),
            driver: "test".into(),
            capabilities: ProviderCapabilities::default(),
        }
    }

    async fn close_thread(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.closed.lock().unwrap().push(thread_id);
        self.on_close.notify_one();
        Ok(())
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let told = request.conversation.history.clone();
        self.told.lock().unwrap().push(told);
        self.forks.lock().unwrap().push(request.conversation.fork);
        let resumed = request.conversation.session_id.clone();
        let cursors = self.cursors.load(Ordering::SeqCst);
        let before = (cursors && resumed.is_some()).then(|| format!("before:{}", request.run.id));
        self.resumed.lock().unwrap().push(resumed);
        let folder = request
            .thread
            .worktree_path
            .clone()
            .unwrap_or(request.workspace_root);
        let work: serde_json::Map<String, Value> =
            serde_json::from_str(&request.prompt.text).unwrap();
        events
            .send(ProviderEvent::TurnStarted {
                thread_id: request.thread.id.clone(),
                run_id: request.run.id.clone(),
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        events
            .send(ProviderEvent::SessionBound {
                turn_id: (!cursors).then(|| request.run.id.to_string()),
                before,
                thread_id: request.thread.id.clone(),
                run_id: request.run.id.clone(),
                session_id: "scripted-session".into(),
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        for (path, content) in &work {
            let path = Path::new(&folder).join(path);
            match content {
                Value::String(text) => {
                    fs::create_dir_all(path.parent().unwrap()).await.unwrap();
                    fs::write(path, text).await.unwrap();
                }
                Value::Null => fs::remove_file(path).await.unwrap(),
                _ => {
                    self.working.notify_one();
                    self.release.notified().await;
                }
            }
        }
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
}

pub(super) async fn git(cwd: &Path, args: &[&str]) -> String {
    let output = tokio::process::Command::new("git")
        .args(["-c", "user.name=Dev", "-c", "user.email=dev@example.com"])
        .args(args)
        .current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .await
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?}: {error}");
    String::from_utf8(output.stdout).unwrap()
}

pub(super) struct App {
    pub(super) temp: tempfile::TempDir,
    pub(super) repo: PathBuf,
    pub(super) agent: Arc<ScriptedAgent>,
    pub(super) runtime: Runtime,
    project_id: ProjectId,
}

async fn launch(temp: &Path, agent: &Arc<ScriptedAgent>, snapshots: bool) -> Runtime {
    let mut providers = ProviderRegistry::default();
    providers.register(agent.clone());
    let store = Store::open(temp.join("state.sqlite")).await.unwrap();
    Runtime::with_workspace(store, providers, temp.join("data"), snapshots)
        .await
        .unwrap()
}

impl App {
    pub(super) async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir(&repo).await.unwrap();
        for name in ["a.txt", "b.txt"] {
            fs::write(repo.join(name), "one\n").await.unwrap();
        }
        git(&repo, &["init", "-q", "-b", "main"]).await;
        git(&repo, &["add", "."]).await;
        git(&repo, &["commit", "-qm", "start"]).await;
        let agent = Arc::new(ScriptedAgent::default());
        let runtime = launch(temp.path(), &agent, true).await;
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Repo".into(),
                workspace_root: repo.display().to_string(),
            })
            .await
            .unwrap();
        Self {
            temp,
            repo,
            agent,
            runtime,
            project_id,
        }
    }

    pub(super) async fn restart(self, snapshots: bool, offline: impl AsyncFnOnce(&Store)) -> Self {
        let Self {
            temp,
            repo,
            agent,
            runtime,
            project_id,
        } = self;
        drop(runtime);
        let store = Store::open(temp.path().join("state.sqlite")).await.unwrap();
        offline(&store).await;
        drop(store);
        let runtime = launch(temp.path(), &agent, snapshots).await;
        Self {
            temp,
            repo,
            agent,
            runtime,
            project_id,
        }
    }

    pub(super) async fn thread(&self, isolated: bool) -> ThreadId {
        let thread_id = ThreadId::new();
        self.runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id: self.project_id.clone(),
                title: "Work".into(),
                model_selection: ModelSelection {
                    provider_instance_id: "scripted".into(),
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: isolated,
                initial_message: None,
            })
            .await
            .unwrap();
        thread_id
    }

    pub(super) async fn send(&self, thread_id: &ThreadId, work: Value) {
        self.runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: thread_id.clone(),
                message_id: MessageId::new(),
                text: work.to_string(),
            })
            .await
            .unwrap();
    }

    pub(super) async fn wait(
        &self,
        thread_id: &ThreadId,
        done: impl Fn(&ThreadState) -> bool,
    ) -> ThreadState {
        let mut events = self.runtime.subscribe_events();
        timeout(Duration::from_secs(60), async {
            loop {
                let state = self.runtime.load_thread(thread_id.clone()).await.unwrap();
                if done(&state) {
                    return state;
                }
                events.recv().await.unwrap();
            }
        })
        .await
        .expect("timed out waiting for the thread")
    }

    pub(super) async fn turn(&self, thread_id: &ThreadId, work: Value) -> Checkpoint {
        self.send(thread_id, work).await;
        let state = self.wait(thread_id, settled).await;
        let checkpoint = state.checkpoints.last().unwrap().clone();
        assert_eq!(checkpoint.status, CheckpointStatus::Completed);
        checkpoint
    }

    pub(super) async fn preview(&self, thread_id: &ThreadId, turn: &Checkpoint) -> RevertPreview {
        self.runtime
            .preview_revert(thread_id.clone(), turn.id.clone())
            .await
            .unwrap()
    }

    pub(super) async fn revert(&self, thread_id: &ThreadId, turn: &Checkpoint) -> Checkpoint {
        let plan = self.preview(thread_id, turn).await.plan;
        self.runtime
            .revert_files(thread_id.clone(), turn.id.clone(), plan)
            .await
            .unwrap();
        self.reverted(thread_id, &turn.id).await
    }

    pub(super) async fn undo(&self, thread_id: &ThreadId, turn: &Checkpoint) -> Checkpoint {
        self.runtime
            .undo_revert(thread_id.clone(), turn.id.clone())
            .await
            .unwrap();
        self.reverted(thread_id, &turn.id).await
    }

    pub(super) async fn reverted(&self, thread_id: &ThreadId, id: &CheckpointId) -> Checkpoint {
        let state = self.wait(thread_id, |state| !state.is_reverting()).await;
        let mut turns = state.checkpoints.into_iter();
        turns.find(|turn| turn.id == *id).unwrap()
    }

    pub(super) async fn read(&self, name: &str) -> String {
        fs::read_to_string(self.repo.join(name)).await.unwrap()
    }
}

pub(super) async fn append(store: &Store, command: OrchestrationCommand) {
    let state = store
        .load_thread(command.thread_id().clone())
        .await
        .unwrap();
    let decision = Orchestrator::decide(&state, &command, Utc::now()).unwrap();
    store.append_command(command, decision).await.unwrap();
}
