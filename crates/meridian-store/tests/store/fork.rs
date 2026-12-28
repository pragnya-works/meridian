use super::{create_command, now};
use meridian_core::domain::{Attachment, ThreadState};
use meridian_core::ids::{CommandId, ThreadId};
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

#[tokio::test]
async fn a_fork_reads_back_as_it_was_decided_and_outlives_the_original() {
    let forked = Forked::new().await;
    let fork = forked.fork().await.unwrap();
    let events = forked.store.events_after(0, 1000).await.unwrap();
    let mut replayed = ThreadState::default();
    for stored in events
        .iter()
        .filter(|stored| stored.event.thread_id == fork)
    {
        replayed.apply(&stored.event);
    }
    let loaded = forked.load(&fork).await;
    assert_eq!(loaded, replayed);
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
        "SELECT COUNT(*) FROM message_attachments",
    ];
    let before = tables.map(count);
    let refused = forked.fork().await.unwrap_err();
    assert!(matches!(refused, StoreError::AttachmentQuota));
    assert_eq!(tables.map(count), before);
}
