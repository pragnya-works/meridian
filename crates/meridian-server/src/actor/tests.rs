use super::*;
use chrono::DateTime;
use meridian_core::domain::{InteractionMode, ModelSelection, ProviderRequestKind, RuntimeMode};
use meridian_core::ids::{CommandId, MessageId, RunId};
use meridian_core::orchestration::OrchestrationCommand as Command;
use serde_json::json;

struct Stage {
    _folder: tempfile::TempDir,
    database: PathBuf,
    actor: RuntimeActor,
    thread_id: ThreadId,
    run_id: RunId,
    question: RuntimeRequestId,
}

impl Stage {
    async fn with_a_question() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let database = folder.path().join("state.sqlite");
        let store = Store::open(&database).await.unwrap();
        let project_id = ProjectId::new();
        let project = Project {
            id: project_id.clone(),
            title: "Project".into(),
            workspace_root: "/tmp".into(),
            created_at: DateTime::UNIX_EPOCH,
            updated_at: DateTime::UNIX_EPOCH,
            archived_at: None,
        };
        store.upsert_project(project).await.unwrap();
        let actor = RuntimeActor {
            store,
            rx: mpsc::channel(1).1,
            notifications: broadcast::channel(8).0,
            permissions: PermissionBroker::default(),
            outbox_ready: Arc::default(),
            live: LiveThreads::default(),
            capture_checkpoints: false,
        };
        let mut stage = Self {
            _folder: folder,
            database,
            actor,
            thread_id: ThreadId::new(),
            run_id: RunId::new(),
            question: RuntimeRequestId::new(),
        };
        stage.start(project_id).await;
        stage
    }

    async fn start(&mut self, project_id: ProjectId) {
        let thread_id = self.thread_id.clone();
        self.save(Command::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            project_id,
            title: "Thread".into(),
            model_selection: ModelSelection {
                provider_instance_id: "agent".into(),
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
        .await;
        self.save(Command::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "go".into(),
            attachments: vec![],
            output_schema: None,
        })
        .await;
        let state = self.actor.store.load_thread(thread_id.clone()).await;
        self.run_id = state.unwrap().runs[0].id.clone();
        self.save(Command::ProviderTurnStarted {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: self.run_id.clone(),
        })
        .await;
        self.save(Command::ProviderPermissionRequest {
            command_id: CommandId::new(),
            thread_id,
            run_id: self.run_id.clone(),
            request_id: self.question.clone(),
            parent_item_id: None,
            kind: ProviderRequestKind::UserInput,
            prompt: "Choose".into(),
            payload: Some(json!({"questions": [{
                "id": "choice",
                "prompt": "Choose one",
                "options": [{"label": "One", "description": null}],
                "multiple": false,
                "required": true,
                "secret": false,
                "text": "alongside",
            }]})),
        })
        .await;
    }

    async fn save(&mut self, command: Command) -> AcceptedCommand {
        self.actor.handle_command(command, vec![]).await.unwrap()
    }

    async fn refused(&mut self, command: Command) -> RuntimeError {
        let refused = self.actor.handle_command(command, vec![]).await;
        refused.unwrap_err()
    }

    fn say(&self, text: &str) -> Command {
        Command::ProviderAssistantMessage {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            message_id: MessageId::new(),
            text: text.into(),
            delta: false,
            stream_timing: None,
        }
    }

    async fn is_held_as_saved(&mut self) -> bool {
        let saved = self.actor.store.load_thread(self.thread_id.clone()).await;
        let Some(held) = self.actor.live.take(&self.thread_id) else {
            return false;
        };
        assert_eq!(*held.state(), saved.unwrap());
        let now = Instant::now();
        self.actor.live.keep(self.thread_id.clone(), held, now);
        true
    }
}

#[tokio::test]
async fn a_command_that_changes_nothing_keeps_the_thread_in_memory() {
    let mut stage = Stage::with_a_question().await;
    assert!(stage.is_held_as_saved().await);
    let answer = Command::UserInputResolve {
        command_id: CommandId::new(),
        thread_id: stage.thread_id.clone(),
        request_id: stage.question.clone(),
        answers: None,
    };
    let refused = stage.refused(answer).await;
    assert!(
        matches!(
            refused,
            RuntimeError::CommandRejected(CommandRejection::RuntimeRequestMissing)
        ),
        "nobody waits for the answer any more: {refused}"
    );
    assert!(stage.is_held_as_saved().await);

    let unknown = Command::UserInputResolve {
        command_id: CommandId::new(),
        thread_id: stage.thread_id.clone(),
        request_id: RuntimeRequestId::new(),
        answers: None,
    };
    stage.refused(unknown).await;
    assert!(stage.is_held_as_saved().await);

    let already_started = Command::ProviderTurnStarted {
        command_id: CommandId::new(),
        thread_id: stage.thread_id.clone(),
        run_id: stage.run_id.clone(),
    };
    assert_eq!(stage.save(already_started).await.last_sequence, 0);
    assert!(stage.is_held_as_saved().await);

    let reply = stage.say("once");
    assert!(!stage.save(reply.clone()).await.duplicate);
    assert!(stage.save(reply).await.duplicate);
    assert!(stage.is_held_as_saved().await);
}

#[tokio::test]
async fn a_write_that_fails_is_followed_by_what_the_database_holds() {
    let mut stage = Stage::with_a_question().await;
    let connection = rusqlite::Connection::open(&stage.database).unwrap();
    let full = "CREATE TRIGGER full BEFORE INSERT ON command_receipts
        BEGIN SELECT RAISE(ABORT,'full'); END;";
    connection.execute_batch(full).unwrap();
    let lost = stage.say("lost");
    stage.refused(lost).await;
    assert!(!stage.is_held_as_saved().await);
    connection.execute_batch("DROP TRIGGER full;").unwrap();
    let kept = stage.say("kept");
    stage.save(kept).await;
    assert!(stage.is_held_as_saved().await);
    let state = stage.actor.store.load_thread(stage.thread_id.clone()).await;
    let texts = state.unwrap().messages;
    let texts = texts.iter().map(|message| message.text.as_str());
    assert_eq!(texts.collect::<Vec<_>>(), ["go", "kept"]);
}
