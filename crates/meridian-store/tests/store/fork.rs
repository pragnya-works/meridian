use super::{create_command, now};
use chrono::TimeDelta;
use meridian_core::domain::{
    Attachment, CheckpointCapture, PermissionDecision, ProviderRequestKind, ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{
    ForkPoint, OrchestrationCommand, Orchestrator, TerminalRunStatus,
};
use meridian_store::{AppendOutcome, Store, StoreError};
use std::path::PathBuf;

struct Forked {
    _directory: tempfile::TempDir,
    database: PathBuf,
    store: Store,
    original: ThreadId,
}

impl Forked {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.sqlite");
        let store = Store::open(&database).await.unwrap();
        let original = ThreadId::new();
        let mut create = create_command(original.clone());
        let OrchestrationCommand::ThreadCreate {
            initial_message: Some(message),
            ..
        } = &mut create
        else {
            panic!("the thread starts with a message");
        };
        let file = |name: &str| Attachment {
            name: name.into(),
            media_type: "text/plain".into(),
            size: 3,
            sha256: name.into(),
        };
        message.attachments = vec![file("a"), file("b")];
        let this = Self {
            _directory: directory,
            database,
            store,
            original,
        };
        let files = vec![b"abc".to_vec(), b"def".to_vec()];
        this.append(create, files).await.unwrap();
        let finish = OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: this.original.clone(),
            run_id: this.load(&this.original).await.runs[0].id.clone(),
            status: TerminalRunStatus::Completed,
            error: None,
        };
        this.append(finish, vec![]).await.unwrap();
        this
    }

    async fn load(&self, thread: &ThreadId) -> ThreadState {
        self.store.load_thread(thread.clone()).await.unwrap()
    }

    async fn append(
        &self,
        command: OrchestrationCommand,
        files: Vec<Vec<u8>>,
    ) -> Result<AppendOutcome, StoreError> {
        let state = self.load(command.thread_id()).await;
        let decision = Orchestrator::decide(&state, &command, now()).unwrap();
        self.store
            .append_command_with_files(command, decision, files)
            .await
    }

    async fn fork(&self) -> Result<ThreadId, StoreError> {
        let fork_id = ThreadId::new();
        let command = OrchestrationCommand::ThreadFork {
            command_id: CommandId::new(),
            thread_id: self.original.clone(),
            fork_id: fork_id.clone(),
            point: ForkPoint::After {
                run_id: self.load(&self.original).await.runs[0].id.clone(),
            },
        };
        self.append(command, vec![]).await?;
        Ok(fork_id)
    }

    async fn files(&self, thread: &ThreadId) -> Vec<Option<Vec<u8>>> {
        let message = self.load(thread).await.messages[0].id.clone();
        let mut found = Vec::new();
        for index in 0..3 {
            let bytes = self.store.find_attachment_bytes(message.clone(), index);
            found.push(bytes.await.unwrap());
        }
        found
    }
}

async fn long_thread(store: &Store, turns: i64) -> ThreadState {
    let thread_id = ThreadId::new();
    let append = async |minute: i64, command: OrchestrationCommand| {
        let state = store.load_thread(thread_id.clone()).await.unwrap();
        let at = now() + TimeDelta::minutes(minute);
        let decision = Orchestrator::decide(&state, &command, at).unwrap();
        store.append_command(command, decision).await.unwrap();
        store.load_thread(thread_id.clone()).await.unwrap()
    };
    let mut create = create_command(thread_id.clone());
    if let OrchestrationCommand::ThreadCreate {
        initial_message, ..
    } = &mut create
    {
        *initial_message = None;
    }
    let mut state = append(0, create).await;
    for turn in 0..turns {
        let minute = 1 + turn * 10;
        let sent = OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: format!("ask {turn}"),
            attachments: vec![],
            output_schema: None,
        };
        let run_id = append(minute, sent).await.runs.last().unwrap().id.clone();
        let request_id = RuntimeRequestId::new();
        let work = [
            OrchestrationCommand::ProviderTurnStarted {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            },
            OrchestrationCommand::ProviderPermissionRequest {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                parent_item_id: None,
                request_id: request_id.clone(),
                kind: ProviderRequestKind::Command,
                prompt: "ls".into(),
                payload: None,
            },
            OrchestrationCommand::PermissionResolve {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                request_id,
                decision: PermissionDecision::Accept,
            },
            OrchestrationCommand::ProviderAssistantMessage {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                message_id: MessageId::new(),
                text: format!("answer {turn}"),
                delta: false,
                stream_timing: None,
            },
            OrchestrationCommand::ProviderTurnFinished {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                status: TerminalRunStatus::Completed,
                error: None,
            },
            OrchestrationCommand::CheckpointCaptured {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id,
                capture: CheckpointCapture {
                    commit_id: Some("after".into()),
                    diff: Some("the diff".into()),
                    ..CheckpointCapture::default()
                },
            },
        ];
        for (command, step) in work.into_iter().zip(1..) {
            state = append(minute + step, command).await;
        }
    }
    state
}

#[tokio::test]
async fn a_fork_is_one_event_and_reads_back_as_decided_however_long_it_is() {
    for turns in [1, 25] {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.sqlite");
        let store = Store::open(&database).await.unwrap();
        let original = long_thread(&store, turns).await;
        let fork_id = ThreadId::new();
        let command = OrchestrationCommand::ThreadFork {
            command_id: CommandId::new(),
            thread_id: original.thread.as_ref().unwrap().id.clone(),
            fork_id: fork_id.clone(),
            point: ForkPoint::After {
                run_id: original.runs.last().unwrap().id.clone(),
            },
        };
        let decision = Orchestrator::decide(&original, &command, now()).unwrap();
        let mut decided = ThreadState::default();
        decided.apply(&decision.events[0]);
        let inherited = decision.inherited.clone();
        decided.runs = inherited.runs;
        decided.turn_items = inherited.turn_items;
        decided.runtime_requests = inherited.runtime_requests;
        decided.checkpoints = inherited.checkpoints;
        let messages = inherited.messages.into_iter();
        decided.messages = messages.map(|inherited| inherited.message).collect();
        let turns = usize::try_from(turns).unwrap();
        assert_eq!(decided.runs.len(), turns);
        assert_eq!(decided.messages.len(), 2 * turns);
        assert_eq!(decided.runtime_requests.len(), turns);
        assert_eq!(decided.checkpoints.len(), turns);
        assert!(decided.turn_items.len() >= 2 * turns);

        let before = store.events_after(0, 10_000).await.unwrap().len();
        let append = store.append_command(command.clone(), decision.clone());
        let first = append.await.unwrap();
        assert_eq!(first.first_sequence, first.last_sequence);
        let events = store.events_after(0, 10_000).await.unwrap();
        assert_eq!(events.len(), before + 1);
        assert_eq!(events.last().unwrap().event, decision.events[0]);
        assert_eq!(store.load_thread(fork_id.clone()).await.unwrap(), decided);

        let again = store.append_command(command, decision).await.unwrap();
        assert!(again.duplicate);
        assert_eq!(again.last_sequence, first.last_sequence);
        let events = store.events_after(0, 10_000).await.unwrap();
        assert_eq!(events.len(), before + 1);
        drop(store);
        let reopened = Store::open(&database).await.unwrap();
        assert_eq!(reopened.load_thread(fork_id).await.unwrap(), decided);
    }
}

#[tokio::test]
async fn a_fork_and_its_files_outlive_the_original() {
    let forked = Forked::new().await;
    let fork = forked.fork().await.unwrap();
    let loaded = forked.load(&fork).await;
    let expected = [Some(b"abc".to_vec()), Some(b"def".to_vec()), None];
    assert_eq!(forked.files(&fork).await, expected);

    let thread_id = forked.original.clone();
    for command in [
        OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            archived: true,
        },
        OrchestrationCommand::ThreadDelete {
            command_id: CommandId::new(),
            thread_id,
            archived_before: None,
        },
    ] {
        forked.append(command, vec![]).await.unwrap();
    }
    assert_eq!(forked.load(&forked.original).await, ThreadState::default());
    assert_eq!(forked.load(&fork).await, loaded);
    assert_eq!(forked.files(&fork).await, expected);
}

#[tokio::test]
async fn a_fork_that_does_not_fit_leaves_nothing_behind() {
    let forked = Forked::new().await;
    let connection = rusqlite::Connection::open(&forked.database).unwrap();
    let count = |query: &str| -> i64 { connection.query_row(query, [], |row| row.get(0)).unwrap() };
    connection
        .execute(
            "UPDATE message_attachments SET size=?1 WHERE ordinal=0",
            [600 * 1024 * 1024],
        )
        .unwrap();
    let tables = [
        "SELECT COUNT(*) FROM events",
        "SELECT COUNT(*) FROM projection_threads",
        "SELECT COUNT(*) FROM projection_runs",
        "SELECT COUNT(*) FROM projection_messages",
        "SELECT COUNT(*) FROM projection_turn_items",
        "SELECT COUNT(*) FROM message_origins",
        "SELECT COUNT(*) FROM message_attachments",
    ];
    let before = tables.map(count);
    let refused = forked.fork().await.unwrap_err();
    assert!(matches!(refused, StoreError::AttachmentQuota));
    assert_eq!(tables.map(count), before);
}
