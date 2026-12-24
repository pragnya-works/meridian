//! Taking a turn's file changes back, end to end: the runtime, its database
//! on disk, its snapshots, a real Git repository and the WebSocket API.

use async_trait::async_trait;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use meridian_core::domain::{
    Checkpoint, CheckpointStatus, InteractionMode, ModelSelection, RunStatus, RuntimeMode,
    ThreadState,
};
use meridian_core::ids::{CheckpointId, CommandId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{OrchestrationCommand, Orchestrator, TerminalRunStatus};
use meridian_core::revert::{FileChange, KeptReason, RevertPreview, RevertStatus};
use meridian_provider::{
    ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent,
    ProviderRegistry, ProviderTurnRequest,
};
use meridian_server::transport::{ServerEnvelope, TransportConfig, serve};
use meridian_server::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime, UpdateThreadInput,
};
use meridian_store::Store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::fs;
use tokio::sync::Notify;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

/// Does what its prompt says: a JSON object of paths and their new text, or
/// null to delete. With `"wait"` it stays at work until released.
#[derive(Default)]
struct ScriptedAgent {
    /// What each turn was told besides its prompt.
    told: Mutex<Vec<Option<String>>>,
    working: Notify,
    release: Notify,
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

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let told = request.conversation.history.clone();
        self.told.lock().unwrap().push(told);
        let folder = request
            .thread
            .worktree_path
            .clone()
            .unwrap_or(request.workspace_root);
        let work: serde_json::Map<String, Value> =
            serde_json::from_str(&request.prompt.text).unwrap();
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

async fn git(cwd: &Path, args: &[&str]) -> String {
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

struct App {
    temp: tempfile::TempDir,
    repo: PathBuf,
    agent: Arc<ScriptedAgent>,
    runtime: Runtime,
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
    async fn new() -> Self {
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

    /// Quits, runs `offline` against the closed database, and starts again.
    async fn restart(self, snapshots: bool, offline: impl AsyncFnOnce(&Store)) -> Self {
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

    async fn thread(&self, isolated: bool) -> ThreadId {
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

    async fn send(&self, thread_id: &ThreadId, work: Value) {
        self.runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: thread_id.clone(),
                message_id: MessageId::new(),
                text: work.to_string(),
            })
            .await
            .unwrap();
    }

    /// Waits for the committed state to satisfy `done`.
    async fn wait(&self, thread_id: &ThreadId, done: impl Fn(&ThreadState) -> bool) -> ThreadState {
        let mut events = self.runtime.subscribe_events();
        timeout(Duration::from_secs(30), async {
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

    /// A finished turn and its snapshot.
    async fn turn(&self, thread_id: &ThreadId, work: Value) -> Checkpoint {
        self.send(thread_id, work).await;
        let state = self.wait(thread_id, settled).await;
        let checkpoint = state.checkpoints.last().unwrap().clone();
        assert_eq!(checkpoint.status, CheckpointStatus::Completed);
        checkpoint
    }

    async fn preview(&self, thread_id: &ThreadId, turn: &Checkpoint) -> RevertPreview {
        self.runtime
            .preview_revert(thread_id.clone(), turn.id.clone())
            .await
            .unwrap()
    }

    async fn revert(&self, thread_id: &ThreadId, turn: &Checkpoint) -> Checkpoint {
        let plan = self.preview(thread_id, turn).await.plan;
        self.runtime
            .revert_files(thread_id.clone(), turn.id.clone(), plan)
            .await
            .unwrap();
        self.reverted(thread_id, &turn.id).await
    }

    async fn undo(&self, thread_id: &ThreadId, turn: &Checkpoint) -> Checkpoint {
        self.runtime
            .undo_revert(thread_id.clone(), turn.id.clone())
            .await
            .unwrap();
        self.reverted(thread_id, &turn.id).await
    }

    /// The checkpoint once no revert is running.
    async fn reverted(&self, thread_id: &ThreadId, id: &CheckpointId) -> Checkpoint {
        let state = self.wait(thread_id, |state| !state.is_reverting()).await;
        let mut turns = state.checkpoints.into_iter();
        turns.find(|turn| turn.id == *id).unwrap()
    }

    async fn read(&self, name: &str) -> String {
        fs::read_to_string(self.repo.join(name)).await.unwrap()
    }
}

fn settled(state: &ThreadState) -> bool {
    state.runs.iter().all(|run| run.status.is_terminal())
        && state.checkpoints.len() == state.runs.len()
}

fn status(turn: &Checkpoint) -> RevertStatus {
    turn.revert.as_ref().unwrap().status
}

/// Decides and stores one command the way the runtime does.
async fn append(store: &Store, command: OrchestrationCommand) {
    let state = store
        .load_thread(command.thread_id().clone())
        .await
        .unwrap();
    let decision = Orchestrator::decide(&state, &command, Utc::now()).unwrap();
    store.append_command(command, decision).await.unwrap();
}

#[tokio::test]
async fn turns_are_taken_back_put_back_and_the_agent_is_told() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    let first = app
        .turn(&thread, json!({"a.txt": "two\n", "new/c.txt": "new\n"}))
        .await;
    app.turn(&thread, json!({"a.txt": "three\n", "b.txt": null}))
        .await;
    let preview = app.preview(&thread, &first).await;
    let planned = preview
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.change))
        .collect::<Vec<_>>();
    assert_eq!(
        planned,
        [
            ("a.txt", FileChange::Restore),
            ("b.txt", FileChange::Recreate),
            ("new/c.txt", FileChange::Delete)
        ]
    );
    assert_eq!(app.read("a.txt").await, "three\n");

    let reverted = app.revert(&thread, &first).await;
    assert_eq!(status(&reverted), RevertStatus::Reverted);
    assert_eq!(
        reverted.revert.unwrap().files,
        ["a.txt", "b.txt", "new/c.txt"]
    );
    assert_eq!(git(&app.repo, &["status", "--porcelain"]).await, "");

    let undone = app.undo(&thread, &first).await;
    assert_eq!(status(&undone), RevertStatus::Undone);
    assert_eq!(app.read("a.txt").await, "three\n");
    assert!(!fs::try_exists(app.repo.join("b.txt")).await.unwrap());

    app.revert(&thread, &first).await;
    let after = app.turn(&thread, json!({"d.txt": "d\n"})).await;
    let told = app.agent.told.lock().unwrap().last().cloned().unwrap();
    let told = told.unwrap();
    assert!(told.contains("took back your changes"), "{told}");
    // What the revert did is not blamed on the turn that follows it.
    let changed = after.files.iter().map(|file| file.path.as_str());
    assert_eq!(changed.collect::<Vec<_>>(), ["d.txt"]);
}

#[tokio::test]
async fn a_follow_up_waits_until_the_files_are_back() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    let turn = app.turn(&thread, json!({"a.txt": "two\n"})).await;
    let plan = app.preview(&thread, &turn).await.plan;
    app.runtime
        .revert_files(thread.clone(), turn.id.clone(), plan)
        .await
        .unwrap();
    // Sent while the revert may still be running.
    app.send(&thread, json!({"b.txt": "two\n"})).await;
    let state = app
        .wait(&thread, |state| settled(state) && !state.is_reverting())
        .await;
    assert_eq!(app.read("a.txt").await, "one\n");
    assert_eq!(app.read("b.txt").await, "two\n");
    assert_eq!(status(&state.checkpoints[0]), RevertStatus::Reverted);
    assert_eq!(state.runs[1].status, RunStatus::Completed);
    let files = &state.checkpoints[1].files;
    assert_eq!(files.len(), 1, "{files:?}");
}

#[tokio::test]
async fn an_agent_at_work_in_the_folder_holds_reverts_off() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    let turn = app.turn(&thread, json!({"a.txt": "two\n"})).await;
    let refused = async |thread: &ThreadId| {
        app.runtime
            .preview_revert(thread.clone(), turn.id.clone())
            .await
            .unwrap_err()
            .to_string()
    };
    // Its own agent.
    app.send(&thread, json!({"wait": true})).await;
    app.agent.working.notified().await;
    let error = refused(&thread).await;
    assert!(error.contains("agent is working"), "{error}");
    app.agent.release.notify_one();
    app.wait(&thread, settled).await;

    // Another thread's agent, in the same folder.
    let plan = app.preview(&thread, &turn).await.plan;
    let other = app.thread(false).await;
    app.send(&other, json!({"wait": true})).await;
    app.agent.working.notified().await;
    let error = refused(&thread).await;
    assert!(error.contains("Another thread’s agent"), "{error}");
    app.runtime
        .revert_files(thread.clone(), turn.id.clone(), plan)
        .await
        .unwrap();
    let failed = app.reverted(&thread, &turn.id).await;
    assert_eq!(status(&failed), RevertStatus::Failed);
    assert_eq!(app.read("a.txt").await, "two\n");
    app.agent.release.notify_one();
    app.wait(&other, settled).await;

    // And one in its own worktree is in nobody's way.
    let isolated = app.thread(true).await;
    app.send(&isolated, json!({"wait": true})).await;
    app.agent.working.notified().await;
    let reverted = app.revert(&thread, &turn).await;
    assert_eq!(status(&reverted), RevertStatus::Reverted);
    assert_eq!(app.read("a.txt").await, "one\n");
    app.agent.release.notify_one();
    app.wait(&isolated, settled).await;
}

#[tokio::test]
async fn an_isolated_thread_is_reverted_in_its_worktree_alone() {
    let app = App::new().await;
    let thread = app.thread(true).await;
    let turn = app.turn(&thread, json!({"a.txt": "two\n"})).await;
    let state = app.runtime.load_thread(thread.clone()).await.unwrap();
    let worktree = PathBuf::from(state.thread.unwrap().worktree_path.unwrap());
    let read = async || fs::read_to_string(worktree.join("a.txt")).await.unwrap();
    assert_eq!(read().await, "two\n");
    fs::write(app.repo.join("a.txt"), "mine\n").await.unwrap();
    app.revert(&thread, &turn).await;
    assert_eq!(read().await, "one\n");
    assert_eq!(app.read("a.txt").await, "mine\n");
}

#[tokio::test]
async fn a_thread_that_moved_to_a_worktree_leaves_what_it_reverted_alone() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    let turn = app.turn(&thread, json!({"a.txt": "two\n"})).await;
    app.revert(&thread, &turn).await;
    app.runtime
        .update_thread(UpdateThreadInput {
            thread_id: thread.clone(),
            title: None,
            model_selection: None,
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: Some(true),
        })
        .await
        .unwrap();
    app.turn(&thread, json!({"b.txt": "two\n"})).await;
    let state = app.runtime.load_thread(thread.clone()).await.unwrap();
    let worktree = PathBuf::from(state.thread.unwrap().worktree_path.unwrap());
    // The same name with the same text, and still another file.
    let theirs = || async { fs::read_to_string(worktree.join("a.txt")).await.unwrap() };
    assert_eq!(theirs().await, "one\n");

    let undone = app.undo(&thread, &turn).await;
    assert_eq!(status(&undone), RevertStatus::Reverted);
    let error = undone.revert.unwrap().error.unwrap();
    assert!(error.contains("works in another folder now"), "{error}");
    assert_eq!(theirs().await, "one\n");
    assert_eq!(app.read("a.txt").await, "one\n");
}

#[tokio::test]
async fn files_changed_after_the_preview_are_not_overwritten() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    let turn = app.turn(&thread, json!({"a.txt": "two\n"})).await;
    let plan = app.preview(&thread, &turn).await.plan;
    fs::write(app.repo.join("a.txt"), "typed just now\n")
        .await
        .unwrap();
    app.runtime
        .revert_files(thread.clone(), turn.id.clone(), plan)
        .await
        .unwrap();
    let failed = app.reverted(&thread, &turn.id).await;
    assert_eq!(status(&failed), RevertStatus::Failed);
    let error = failed.revert.unwrap().error.unwrap();
    assert!(error.contains("Review it again"), "{error}");
    assert_eq!(app.read("a.txt").await, "typed just now\n");
    // The thread is not stuck: it can be reviewed again, or go on.
    let preview = app.preview(&thread, &turn).await;
    assert!(preview.files[0].edited);
    assert_eq!(
        status(&app.revert(&thread, &turn).await),
        RevertStatus::Reverted
    );
    app.turn(&thread, json!({"b.txt": "two\n"})).await;
}

#[tokio::test]
async fn a_revert_asked_for_just_before_quitting_happens_on_the_next_launch() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    let turn = app.turn(&thread, json!({"a.txt": "two\n"})).await;
    let plan = app.preview(&thread, &turn).await.plan;
    let app = app
        .restart(true, async |store| {
            append(
                store,
                OrchestrationCommand::CheckpointRevertRequest {
                    command_id: CommandId::new(),
                    thread_id: thread.clone(),
                    checkpoint_id: turn.id.clone(),
                    plan,
                },
            )
            .await;
        })
        .await;
    let reverted = app.reverted(&thread, &turn.id).await;
    assert_eq!(status(&reverted), RevertStatus::Reverted);
    assert_eq!(app.read("a.txt").await, "one\n");
}

#[tokio::test]
async fn a_revert_cut_off_halfway_is_finished_and_can_still_be_undone() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    let turn = app
        .turn(&thread, json!({"a.txt": "two\n", "b.txt": "two\n"}))
        .await;
    // A complete revert tells what the worker records before writing.
    let revert = app.revert(&thread, &turn).await.revert.unwrap();
    app.undo(&thread, &turn).await;
    fs::write(app.repo.join("a.txt"), "one\n").await.unwrap();
    let command = |command| match command {
        "request" => OrchestrationCommand::CheckpointRevertRequest {
            command_id: CommandId::new(),
            thread_id: thread.clone(),
            checkpoint_id: turn.id.clone(),
            plan: revert.plan.clone(),
        },
        _ => OrchestrationCommand::CheckpointRevertStarted {
            command_id: CommandId::new(),
            thread_id: thread.clone(),
            checkpoint_id: turn.id.clone(),
            repositories: revert.repositories.clone(),
            kept: vec![],
        },
    };
    // Killed with one of two files written, and started again with
    // snapshots turned off.
    let app = app
        .restart(false, async |store| {
            append(store, command("request")).await;
            append(store, command("started")).await;
        })
        .await;
    let finished = app.reverted(&thread, &turn.id).await;
    assert_eq!(status(&finished), RevertStatus::Reverted);
    assert_eq!(finished.revert.unwrap().files, ["a.txt", "b.txt"]);
    assert_eq!(
        (app.read("a.txt").await, app.read("b.txt").await),
        ("one\n".into(), "one\n".into())
    );

    let undone = app.undo(&thread, &turn).await;
    assert_eq!(status(&undone), RevertStatus::Undone);
    assert_eq!(app.read("a.txt").await, "two\n");
    // A new revert has nowhere to record what it would replace.
    let error = app
        .runtime
        .preview_revert(thread, turn.id)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("turned off"), "{error}");
}

#[tokio::test]
async fn a_revert_that_cannot_run_ends_and_lets_the_thread_go_on() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    let turn = app.turn(&thread, json!({"a.txt": "two\n"})).await;
    let plan = app.preview(&thread, &turn).await.plan;
    fs::remove_dir_all(app.temp.path().join("data/checkpoints"))
        .await
        .unwrap();
    app.runtime
        .revert_files(thread.clone(), turn.id.clone(), plan)
        .await
        .unwrap();
    let failed = app.reverted(&thread, &turn.id).await;
    assert_eq!(status(&failed), RevertStatus::Failed);
    assert_eq!(app.read("a.txt").await, "two\n");
    app.send(&thread, json!({"b.txt": "two\n"})).await;
    app.wait(&thread, |state| {
        state.runs[1].status == RunStatus::Completed
    })
    .await;
}

#[tokio::test]
async fn clients_preview_revert_and_undo_over_the_websocket() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    let turn = app
        .turn(&thread, json!({"a.txt": "two\n", "b.txt": "two\n"}))
        .await;
    let server = serve(
        app.runtime.clone(),
        TransportConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            auth_token: Some("test-token".into()),
        },
    )
    .await
    .unwrap();
    let mut request = format!("ws://{}/ws", server.local_addr())
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", "Bearer test-token".parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let mut call = async |method: &str, params: Value| -> Result<Value, String> {
        let request = json!({"id": method, "method": method, "params": params});
        let request = Message::Text(request.to_string().into());
        socket.send(request).await.unwrap();
        timeout(Duration::from_secs(20), async {
            loop {
                let Message::Text(text) = socket.next().await.unwrap().unwrap() else {
                    continue;
                };
                if let ServerEnvelope::Response { id, result, error } =
                    serde_json::from_str(&text).unwrap()
                    && id == method
                {
                    return match error {
                        Some(error) => Err(error.message),
                        None => Ok(result.unwrap()),
                    };
                }
            }
        })
        .await
        .expect("no answer")
    };
    let turn_params = json!({"thread_id": thread, "checkpoint_id": turn.id});
    let preview = call("checkpoint.preview-revert", turn_params.clone())
        .await
        .unwrap();
    assert_eq!(preview["files"][0]["path"], "a.txt");
    assert_eq!(preview["files"][0]["change"], "restore");
    let error = call("checkpoint.revert", turn_params.clone())
        .await
        .unwrap_err();
    assert!(error.contains("plan"), "a request names its plan: {error}");
    let mut request = turn_params.clone();
    request["plan"] = preview["plan"].clone();
    call("checkpoint.revert", request).await.unwrap();
    let reverted = app.reverted(&thread, &turn.id).await;
    assert_eq!(status(&reverted), RevertStatus::Reverted);
    assert_eq!(app.read("a.txt").await, "one\n");

    // One file moves on; the undo says which it left.
    fs::write(app.repo.join("a.txt"), "newer\n").await.unwrap();
    call("checkpoint.undo-revert", turn_params).await.unwrap();
    let undone = app.reverted(&thread, &turn.id).await.revert.unwrap();
    assert_eq!(undone.status, RevertStatus::Undone);
    assert_eq!(undone.files, ["b.txt"]);
    assert_eq!(undone.kept[0].reason, KeptReason::ChangedSince);

    let unknown = json!({"thread_id": thread, "checkpoint_id": CheckpointId::new()});
    let error = call("checkpoint.preview-revert", unknown)
        .await
        .unwrap_err();
    assert!(!error.is_empty());
}
