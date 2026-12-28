use super::agents::FileWritingProvider;
use meridian_core::domain::{
    InteractionMode, ModelSelection, RunStatus, RuntimeMode, Thread, ThreadState, TurnItemKind,
    TurnItemStatus,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{
    ForkPoint, MessageInput, OrchestrationCommand, TerminalRunStatus,
};
use meridian_core::revert::RevertStatus;
use meridian_provider::{
    ProviderDriver, ProviderError, ProviderEvent, ProviderRegistry, ProviderTurnRequest,
};
use meridian_server::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime, UpdateThreadInput,
};
use meridian_store::Store;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

pub(super) const WRITTEN: &str = "nested-repo/src/lib.rs";

struct ShellProvider;

#[async_trait::async_trait]
impl ProviderDriver for ShellProvider {
    fn instance_id(&self) -> &str {
        "shell"
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let (thread_id, run_id) = (request.thread.id, request.run.id);
        let send = async |event| {
            let sent = events.send(event).await;
            sent.map_err(|_| ProviderError::EventConsumerStopped)
        };
        send(ProviderEvent::TurnStarted {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        })
        .await?;
        for command in request.prompt.text.lines() {
            if let Some(file) = command.strip_prefix("meanwhile ") {
                let theirs = tokio::fs::write(file, "written by someone else");
                theirs.await.unwrap();
                continue;
            }
            send(ProviderEvent::TurnItemUpdate {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                item_id: TurnItemId::new(),
                parent_item_id: None,
                kind: TurnItemKind::ToolCall,
                status: TurnItemStatus::Completed,
                title: Some(command.into()),
                text: None,
                payload: Some(json!({"kind": "execute", "rawInput": {"command": command}})),
                append_text: false,
            })
            .await?;
        }
        send(ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        })
        .await
    }
}

pub(super) struct Stage {
    pub(super) directory: tempfile::TempDir,
    pub(super) project_id: ProjectId,
    pub(super) runtime: Runtime,
}

pub(super) fn git(cwd: &Path, args: &[&str]) -> String {
    let mut command = std::process::Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command.args(args).current_dir(cwd).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn seed(repo: &Path) {
    std::fs::create_dir(repo).unwrap();
    git(repo, &["init", "-q"]);
    git(repo, &["config", "user.email", "test@example.com"]);
    git(repo, &["config", "user.name", "Test"]);
    std::fs::write(repo.join("README.md"), "base").unwrap();
    git(repo, &["add", "--all"]);
    git(repo, &["commit", "-qm", "base"]);
}

fn save_and_commit(worktree: &Path) {
    git(worktree, &["add", "README.md"]);
    std::fs::write(worktree.join("saved.txt"), "committed").unwrap();
    git(worktree, &["add", "saved.txt"]);
    git(worktree, &["commit", "-qm", "work"]);
}

pub(super) async fn open(directory: &Path) -> Runtime {
    let store = Store::open(directory.join("state.sqlite")).await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(FileWritingProvider("writer")));
    providers.register(Arc::new(ShellProvider));
    Runtime::with_workspace(store, providers, directory.join("data"), true)
        .await
        .unwrap()
}

impl Stage {
    pub(super) async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        let seeded = repo.clone();
        let seeding = tokio::task::spawn_blocking(move || seed(&seeded));
        seeding.await.unwrap();
        let runtime = open(directory.path()).await;
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Forks".into(),
                workspace_root: repo.display().to_string(),
            })
            .await
            .unwrap();
        Self {
            directory,
            project_id,
            runtime,
        }
    }

    pub(super) fn repo(&self) -> PathBuf {
        self.directory.path().join("repo")
    }

    pub(super) async fn thread(&self, text: &str, isolated: bool) -> ThreadId {
        self.thread_with("writer", text, isolated).await
    }

    pub(super) async fn thread_with(&self, agent: &str, text: &str, isolated: bool) -> ThreadId {
        let thread_id = ThreadId::new();
        self.runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id: self.project_id.clone(),
                title: "Original".into(),
                model_selection: ModelSelection {
                    provider_instance_id: agent.into(),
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
                    text: text.into(),
                    attachments: vec![],
                    output_schema: None,
                }),
            })
            .await
            .unwrap();
        self.settled(&thread_id, 1).await;
        thread_id
    }

    pub(super) async fn state(&self, thread: &ThreadId) -> ThreadState {
        self.runtime.load_thread(thread.clone()).await.unwrap()
    }

    pub(super) async fn summary(&self, thread: &ThreadId) -> Thread {
        self.state(thread).await.thread.unwrap()
    }

    pub(super) async fn wait(
        &self,
        thread: &ThreadId,
        done: impl Fn(&ThreadState) -> bool,
    ) -> ThreadState {
        let mut events = self.runtime.subscribe_events();
        let waiting = async {
            loop {
                let state = self.state(thread).await;
                if done(&state) {
                    return state;
                }
                match events.recv().await {
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => panic!("the runtime stopped"),
                }
            }
        };
        let waited = timeout(Duration::from_secs(20), waiting).await;
        waited.expect("the thread did not settle")
    }

    pub(super) async fn settled(&self, thread: &ThreadId, turns: usize) -> ThreadState {
        let state = self.wait(thread, |state| state.checkpoints.len() == turns);
        let state = state.await;
        let last = state.runs.last().unwrap();
        assert_eq!(last.status, RunStatus::Completed, "{:?}", last.error);
        state
    }

    pub(super) async fn say(&self, thread: &ThreadId, text: &str) {
        let turns = self.state(thread).await.checkpoints.len() + 1;
        self.runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: thread.clone(),
                message_id: MessageId::new(),
                text: text.into(),
            })
            .await
            .unwrap();
        self.settled(thread, turns).await;
    }

    pub(super) async fn fork(&self, thread: &ThreadId) -> ThreadId {
        let run_id = self.state(thread).await.runs[0].id.clone();
        self.fork_after(thread, run_id).await
    }

    pub(super) async fn fork_after(&self, thread: &ThreadId, run_id: RunId) -> ThreadId {
        let fork = ThreadId::new();
        let point = ForkPoint::After { run_id };
        let forked = self
            .runtime
            .fork_thread(thread.clone(), fork.clone(), point);
        forked.await.unwrap();
        fork
    }

    pub(super) async fn folder(&self, thread: &ThreadId) -> PathBuf {
        PathBuf::from(self.summary(thread).await.worktree_path.unwrap())
    }

    pub(super) async fn delete(&self, thread: &ThreadId) {
        let archive = self.runtime.set_thread_archived(thread.clone(), true);
        archive.await.unwrap();
        self.runtime.delete_thread(thread.clone()).await.unwrap();
    }
}

pub(super) fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[tokio::test]
async fn an_isolated_fork_works_on_its_own_copy_and_outlives_the_original() {
    let stage = Stage::new().await;
    let original = stage.thread("first", true).await;
    let source = stage.folder(&original).await;
    tokio::fs::write(source.join("draft.txt"), "unsaved")
        .await
        .unwrap();
    let fork = stage.fork(&original).await;
    let waiting = stage.summary(&fork).await;
    assert!(waiting.worktree_isolation && waiting.worktree_path.is_none());
    let nested = stage.fork(&fork).await;

    stage.say(&fork, "in the fork").await;
    let folder = stage.folder(&fork).await;
    assert_ne!(folder, source);
    assert_eq!(read(folder.join("draft.txt")), "unsaved");
    assert_eq!(read(folder.join(WRITTEN)), "in the fork");
    assert_eq!(read(source.join(WRITTEN)), "first");
    assert!(!stage.repo().join(WRITTEN).exists());

    stage.say(&nested, "in the fork of the fork").await;
    let nested = stage.folder(&nested).await;
    assert_eq!(read(nested.join("draft.txt")), "unsaved");

    stage.delete(&original).await;
    stage.say(&fork, "after the original is gone").await;
    assert_eq!(read(folder.join(WRITTEN)), "after the original is gone");
    assert_eq!(read(folder.join("draft.txt")), "unsaved");
}

#[tokio::test]
async fn a_fork_reverts_its_own_turns_but_not_the_ones_it_was_given() {
    let stage = Stage::new().await;
    let original = stage.thread("first", false).await;
    let fork = stage.fork(&original).await;
    stage.say(&fork, "second").await;
    let state = stage.state(&fork).await;
    let [given, own] = &state.checkpoints[..] else {
        panic!("expected two checkpoints: {:?}", state.checkpoints);
    };
    assert_eq!(
        given.files,
        stage.state(&original).await.checkpoints[0].files
    );
    let refused = stage.runtime.preview_revert(fork.clone(), given.id.clone());
    let refused = refused.await.unwrap_err().to_string();
    assert!(refused.contains("original thread"), "{refused}");

    let preview = stage.runtime.preview_revert(fork.clone(), own.id.clone());
    let plan = preview.await.unwrap().plan;
    let revert = stage
        .runtime
        .revert_files(fork.clone(), own.id.clone(), plan);
    revert.await.unwrap();
    stage
        .wait(&fork, |state| {
            let revert = state.checkpoints[1].revert.as_ref();
            revert.is_some_and(|revert| revert.status == RevertStatus::Reverted)
        })
        .await;
    assert_eq!(read(stage.repo().join(WRITTEN)), "first");
}

#[tokio::test]
async fn a_fork_can_move_from_the_project_folder_into_a_worktree() {
    let stage = Stage::new().await;
    let original = stage.thread("first", false).await;
    let fork = stage.fork(&original).await;
    let isolate = stage.runtime.update_thread(UpdateThreadInput {
        thread_id: fork.clone(),
        title: None,
        model_selection: None,
        runtime_mode: None,
        interaction_mode: None,
        worktree_isolation: Some(true),
    });
    isolate.await.unwrap();
    tokio::fs::write(stage.repo().join("README.md"), "edited")
        .await
        .unwrap();
    stage.say(&fork, "in the fork").await;
    let folder = stage.folder(&fork).await;
    assert_eq!(read(folder.join("README.md")), "edited");
    assert_eq!(read(stage.repo().join(WRITTEN)), "first");
}

#[tokio::test]
async fn a_fork_waits_through_a_restart_and_a_deleted_original() {
    let mut stage = Stage::new().await;
    let original = stage.thread("first", true).await;
    let source = stage.folder(&original).await;
    let worked = source.clone();
    let committing = tokio::task::spawn_blocking(move || save_and_commit(&worked));
    committing.await.unwrap();
    let fork = stage.fork(&original).await;
    let before = stage.state(&fork).await;
    stage.delete(&original).await;

    let elsewhere = tempfile::tempdir().unwrap();
    let parked = open(elsewhere.path()).await;
    drop(std::mem::replace(&mut stage.runtime, parked));
    let database = stage.directory.path().to_owned();
    stage.runtime = timeout(Duration::from_secs(20), open(&database))
        .await
        .unwrap();
    assert_eq!(stage.state(&fork).await, before);
    stage.say(&fork, "after the restart").await;
    let folder = stage.folder(&fork).await;
    assert_eq!(read(folder.join("saved.txt")), "committed");
}

#[tokio::test]
async fn many_forks_at_once_stay_complete_and_apart() {
    let stage = Stage::new().await;
    let original = stage.thread("first", true).await;
    let first = stage.state(&original).await.runs[0].id.clone();
    let forks = futures_util::future::join_all((0..8).map(|_| {
        let (stage, original, first) = (&stage, &original, first.clone());
        async move { stage.fork_after(original, first).await }
    }));
    let (forks, ()) = tokio::join!(forks, stage.say(&original, "second"));
    let said = forks.iter().enumerate().map(|(index, fork)| {
        let stage = &stage;
        async move { stage.say(fork, &format!("fork {index}")).await }
    });
    futures_util::future::join_all(said).await;
    for (index, fork) in forks.iter().enumerate() {
        let state = stage.state(fork).await;
        let texts = state.turn_items.iter().filter_map(|item| item.text.clone());
        assert_eq!(
            texts.collect::<Vec<_>>(),
            ["first", &format!("fork {index}")]
        );
        let written = tokio::fs::read_to_string(stage.folder(fork).await.join(WRITTEN));
        let written = written.await.unwrap();
        assert_eq!(written, format!("fork {index}"));
    }
    let written = tokio::fs::read_to_string(stage.folder(&original).await.join(WRITTEN));
    assert_eq!(written.await.unwrap(), "second");
}

#[tokio::test]
async fn deleting_a_project_takes_its_forks_with_it() {
    let stage = Stage::new().await;
    let original = stage.thread("first", true).await;
    let fork = stage.fork(&original).await;
    stage.say(&fork, "second").await;
    let deleted = stage.runtime.delete_project(stage.project_id.clone());
    deleted.await.unwrap();
    assert!(stage.runtime.list_threads().await.unwrap().is_empty());
    assert_eq!(stage.state(&fork).await, ThreadState::default());
}

#[tokio::test]
async fn a_fork_does_not_record_the_originals_folder_as_one_it_worked_in() {
    let stage = Stage::new().await;
    let original = stage.thread_with("shell", "true", true).await;
    let source = stage.folder(&original).await;
    let visit = format!("cd {}", source.display());
    stage.say(&original, &visit).await;
    let last = stage.state(&original).await.runs[1].id.clone();
    let fork = stage.fork_after(&original, last).await;
    let meanwhile = format!("ls\nmeanwhile {}", source.join("theirs.txt").display());
    stage.say(&fork, &meanwhile).await;
    let state = stage.state(&fork).await;
    let own = state.checkpoints.last().unwrap();
    assert_eq!(own.files, [], "{own:?}");
    assert_eq!(own.repositories, []);
    assert!(own.folders.is_empty(), "{:?}", own.folders);
}

#[tokio::test]
async fn a_resent_branch_command_is_accepted_once_and_never_replaces_a_thread() {
    let stage = Stage::new().await;
    let original = stage.thread("first", false).await;
    let fork = ThreadId::new();
    let run_id = stage.state(&original).await.runs[0].id.clone();
    let command = |command_id: &CommandId, fork_id: &ThreadId| OrchestrationCommand::ThreadFork {
        command_id: command_id.clone(),
        thread_id: original.clone(),
        fork_id: fork_id.clone(),
        point: ForkPoint::After {
            run_id: run_id.clone(),
        },
    };
    let first = CommandId::new();
    let accepted = stage.runtime.submit(command(&first, &fork)).await.unwrap();
    let resent = stage.runtime.submit(command(&first, &fork)).await.unwrap();
    assert!(!accepted.duplicate && resent.duplicate);
    assert_eq!(resent.first_sequence, accepted.first_sequence);

    let kept = stage.state(&fork).await;
    for taken in [&fork, &original] {
        let again = stage.runtime.submit(command(&CommandId::new(), taken));
        let refused = again.await.unwrap_err().to_string();
        assert!(refused.contains("already exists"), "{refused}");
    }
    assert_eq!(stage.state(&fork).await, kept);
}
