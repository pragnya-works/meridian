//! SQLite-backed durable event store, projections, receipts, and outbox intents.

mod search;

pub use search::{MessageMatch, MessageMatches};

use chrono::{DateTime, SecondsFormat, Utc};
use meridian_core::domain::{
    Attachment, Checkpoint, Message, Project, Run, RuntimeRequest, Thread, ThreadState, TurnItem,
};
use meridian_core::git::{GitAction, GitOperation};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, DomainEvent, DomainEventKind, EffectIntent, OrchestrationCommand,
};
use meridian_core::search::SearchQuery;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Semaphore, mpsc, oneshot};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("store worker stopped")]
    WorkerStopped,
    #[error("invalid timestamp in database: {0}")]
    InvalidTimestamp(String),
    #[error("invalid id in database: {0}")]
    InvalidId(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("this database is already in use by another Meridian runtime")]
    RuntimeAlreadyRunning,
    #[error("message ID is already in use")]
    MessageIdConflict,
    #[error("attachment storage is full (1 GiB per Meridian database)")]
    AttachmentQuota,
    #[error("attachment bytes do not match the message")]
    InvalidAttachments,
    #[error("project still has threads that were not deleted with it")]
    ProjectNotEmpty,
}

type StoreResult<T> = Result<T, StoreError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppendOutcome {
    pub duplicate: bool,
    pub first_sequence: i64,
    pub last_sequence: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredEvent {
    pub sequence: i64,
    pub event: DomainEvent,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OutboxEffect {
    pub effect_id: String,
    pub thread_id: ThreadId,
    pub run_id: Option<meridian_core::ids::RunId>,
    pub status: String,
    pub intent: EffectIntent,
}

enum StoreRequest {
    Append {
        command: Box<OrchestrationCommand>,
        decision: Box<CommandDecision>,
        files: Vec<Vec<u8>>,
        reply: oneshot::Sender<StoreResult<AppendOutcome>>,
    },
    LoadThread {
        thread_id: ThreadId,
        reply: oneshot::Sender<StoreResult<ThreadState>>,
    },
    GetThread {
        thread_id: ThreadId,
        reply: oneshot::Sender<StoreResult<Option<Thread>>>,
    },
    SubmittedMessage {
        thread_id: ThreadId,
        message_id: MessageId,
        text: String,
        attachments: Vec<Attachment>,
        reply: oneshot::Sender<StoreResult<Option<AppendOutcome>>>,
    },
    AttachmentBytes {
        message_id: MessageId,
        index: usize,
        reply: oneshot::Sender<StoreResult<Option<Vec<u8>>>>,
    },
    ListThreads {
        reply: oneshot::Sender<StoreResult<Vec<Thread>>>,
    },
    ArchivedBefore {
        cutoff: DateTime<Utc>,
        after: Option<(DateTime<Utc>, ThreadId)>,
        limit: usize,
        reply: oneshot::Sender<StoreResult<Vec<Thread>>>,
    },
    ListProjects {
        reply: oneshot::Sender<StoreResult<Vec<Project>>>,
    },
    SearchMessages {
        query: SearchQuery,
        limit: usize,
        reply: oneshot::Sender<StoreResult<MessageMatches>>,
    },
    EventsAfter {
        sequence: i64,
        limit: usize,
        reply: oneshot::Sender<StoreResult<Vec<StoredEvent>>>,
    },
    RequeueRunningEffects {
        reply: oneshot::Sender<StoreResult<usize>>,
    },
    HasRunningEffects {
        reply: oneshot::Sender<StoreResult<bool>>,
    },
    ClaimEffects {
        limit: usize,
        reply: oneshot::Sender<StoreResult<Vec<OutboxEffect>>>,
    },
    CompleteEffect {
        effect_id: String,
        error: Option<String>,
        reply: oneshot::Sender<StoreResult<()>>,
    },
    ReleaseEffect {
        effect_id: String,
        reply: oneshot::Sender<StoreResult<()>>,
    },
    ForgetFinishedEffects {
        thread_id: ThreadId,
        reply: oneshot::Sender<StoreResult<()>>,
    },
    UpsertProject {
        project: Project,
        reply: oneshot::Sender<StoreResult<()>>,
    },
    GetProject {
        project_id: ProjectId,
        reply: oneshot::Sender<StoreResult<Option<Project>>>,
    },
    DeleteProject {
        project_id: ProjectId,
        deletions: Vec<(OrchestrationCommand, CommandDecision)>,
        reply: oneshot::Sender<StoreResult<Option<AppendOutcome>>>,
    },
}

#[derive(Clone)]
pub struct Store {
    tx: mpsc::Sender<StoreRequest>,
    path: Option<PathBuf>,
    /// Lets one search at a time read the database.
    searches: Arc<Semaphore>,
}

impl Store {
    pub async fn open(path: impl AsRef<Path>) -> StoreResult<Self> {
        Self::open_with_worker(path.as_ref().to_path_buf()).await
    }

    pub async fn open_in_memory() -> StoreResult<Self> {
        Self::spawn(|| migrated(Connection::open_in_memory()?)).await
    }

    async fn open_with_worker(path: PathBuf) -> StoreResult<Self> {
        let database = path.clone();
        let mut store = Self::spawn(move || {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            #[cfg(unix)]
            protect_database(&path)?;
            let _setup = lock_setup(&path)?;
            migrated(Connection::open(&path)?)
        })
        .await?;
        store.path = Some(database.canonicalize()?);
        Ok(store)
    }

    /// SQLite calls block, so the connection lives on its own OS thread and
    /// async callers never stall a runtime worker on disk I/O or fsync.
    async fn spawn(
        open: impl FnOnce() -> StoreResult<Connection> + Send + 'static,
    ) -> StoreResult<Self> {
        let (tx, mut rx) = mpsc::channel::<StoreRequest>(256);
        let (ready_tx, ready_rx) = oneshot::channel();
        std::thread::Builder::new()
            .name("meridian-store".to_owned())
            .spawn(move || {
                let mut connection = match open() {
                    Ok(connection) => {
                        let _ = ready_tx.send(Ok(()));
                        connection
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                Self::serve(&mut connection, &mut rx);
            })?;
        ready_rx.await.map_err(|_| StoreError::WorkerStopped)??;
        Ok(Self {
            tx,
            path: None,
            searches: Arc::new(Semaphore::new(1)),
        })
    }

    fn serve(connection: &mut Connection, rx: &mut mpsc::Receiver<StoreRequest>) {
        while let Some(request) = rx.blocking_recv() {
            match request {
                StoreRequest::Append {
                    command,
                    decision,
                    files,
                    reply,
                } => {
                    let _ = reply.send(append_command(connection, &command, &decision, &files));
                }
                StoreRequest::LoadThread { thread_id, reply } => {
                    let _ = reply.send(load_thread(connection, &thread_id));
                }
                StoreRequest::GetThread { thread_id, reply } => {
                    let _ = reply.send(get_thread(connection, &thread_id));
                }
                StoreRequest::SubmittedMessage {
                    thread_id,
                    message_id,
                    text,
                    attachments,
                    reply,
                } => {
                    let _ = reply.send(submitted_message(
                        connection,
                        &thread_id,
                        &message_id,
                        &text,
                        &attachments,
                    ));
                }
                StoreRequest::AttachmentBytes {
                    message_id,
                    index,
                    reply,
                } => {
                    let _ = reply.send(connection.query_row(
                        "SELECT content FROM message_attachments WHERE message_id=?1 AND ordinal=?2",
                        params![message_id.as_str(), index as i64],
                        |row| row.get(0),
                    ).optional().map_err(Into::into));
                }
                StoreRequest::ListThreads { reply } => {
                    let _ = reply.send(list_threads(connection));
                }
                StoreRequest::ArchivedBefore {
                    cutoff,
                    after,
                    limit,
                    reply,
                } => {
                    let _ = reply.send(archived_before(connection, cutoff, after, limit));
                }
                StoreRequest::ListProjects { reply } => {
                    let _ = reply.send(list_projects(connection));
                }
                StoreRequest::SearchMessages {
                    query,
                    limit,
                    reply,
                } => {
                    let _ = reply.send(search::search_messages(connection, &query, limit));
                }
                StoreRequest::EventsAfter {
                    sequence,
                    limit,
                    reply,
                } => {
                    let _ = reply.send(events_after(connection, sequence, limit));
                }
                StoreRequest::RequeueRunningEffects { reply } => {
                    let _ = reply.send(requeue_running_effects(connection));
                }
                StoreRequest::HasRunningEffects { reply } => {
                    let _ = reply.send(has_running_effects(connection));
                }
                StoreRequest::ClaimEffects { limit, reply } => {
                    let _ = reply.send(claim_effects(connection, limit));
                }
                StoreRequest::CompleteEffect {
                    effect_id,
                    error,
                    reply,
                } => {
                    let _ = reply.send(complete_effect(connection, &effect_id, error.as_deref()));
                }
                StoreRequest::ReleaseEffect { effect_id, reply } => {
                    let _ = reply.send(release_effect(connection, &effect_id));
                }
                StoreRequest::ForgetFinishedEffects { thread_id, reply } => {
                    let _ = reply.send(forget_finished_effects(connection, &thread_id));
                }
                StoreRequest::UpsertProject { project, reply } => {
                    let _ = reply.send(upsert_project(connection, &project));
                }
                StoreRequest::GetProject { project_id, reply } => {
                    let _ = reply.send(get_project(connection, &project_id));
                }
                StoreRequest::DeleteProject {
                    project_id,
                    deletions,
                    reply,
                } => {
                    let _ = reply.send(delete_project(connection, &project_id, &deletions));
                }
            }
        }
    }

    async fn send<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<StoreResult<T>>) -> StoreRequest,
    ) -> StoreResult<T> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(make(reply))
            .await
            .map_err(|_| StoreError::WorkerStopped)?;
        rx.await.map_err(|_| StoreError::WorkerStopped)?
    }

    pub async fn append_command(
        &self,
        command: OrchestrationCommand,
        decision: CommandDecision,
    ) -> StoreResult<AppendOutcome> {
        self.append_command_with_files(command, decision, vec![])
            .await
    }

    pub async fn append_command_with_files(
        &self,
        command: OrchestrationCommand,
        decision: CommandDecision,
        files: Vec<Vec<u8>>,
    ) -> StoreResult<AppendOutcome> {
        self.send(|reply| StoreRequest::Append {
            command: Box::new(command),
            decision: Box::new(decision),
            files,
            reply,
        })
        .await
    }

    pub async fn load_thread(&self, thread_id: ThreadId) -> StoreResult<ThreadState> {
        self.send(|reply| StoreRequest::LoadThread { thread_id, reply })
            .await
    }

    pub async fn get_thread(&self, thread_id: ThreadId) -> StoreResult<Option<Thread>> {
        self.send(|reply| StoreRequest::GetThread { thread_id, reply })
            .await
    }

    /// The file whose lock marks this database as owned by one running
    /// runtime. `None` for databases that live only in memory.
    pub fn runtime_lock_path(&self) -> Option<PathBuf> {
        let mut name = self.path.as_ref()?.as_os_str().to_owned();
        name.push(".runtime-lock");
        Some(name.into())
    }

    pub fn lock_runtime(&self) -> StoreResult<Option<File>> {
        let Some(name) = self.runtime_lock_path() else {
            return Ok(None);
        };
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(name)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Err(StoreError::RuntimeAlreadyRunning),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    pub async fn submitted_message(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
        text: String,
        attachments: Vec<Attachment>,
    ) -> StoreResult<Option<AppendOutcome>> {
        self.send(|reply| StoreRequest::SubmittedMessage {
            thread_id,
            message_id,
            text,
            attachments,
            reply,
        })
        .await
    }

    pub async fn attachment_bytes(
        &self,
        message_id: MessageId,
        index: usize,
    ) -> StoreResult<Vec<u8>> {
        self.find_attachment_bytes(message_id, index)
            .await?
            .ok_or_else(|| rusqlite::Error::QueryReturnedNoRows.into())
    }

    pub async fn find_attachment_bytes(
        &self,
        message_id: MessageId,
        index: usize,
    ) -> StoreResult<Option<Vec<u8>>> {
        self.send(|reply| StoreRequest::AttachmentBytes {
            message_id,
            index,
            reply,
        })
        .await
    }

    pub fn attachment_cache_path(&self) -> Option<PathBuf> {
        self.path.as_ref().map(|path| {
            let mut name = path.as_os_str().to_owned();
            name.push(".attachments");
            PathBuf::from(name)
        })
    }

    pub async fn list_threads(&self) -> StoreResult<Vec<Thread>> {
        self.send(|reply| StoreRequest::ListThreads { reply }).await
    }

    /// One page of threads archived at or before `cutoff`, ordered by archive
    /// time then ID. Pass the last thread's `(archived_at, id)` as `after` to
    /// read the next page; threads removed between pages never shift it.
    pub async fn archived_before(
        &self,
        cutoff: DateTime<Utc>,
        after: Option<(DateTime<Utc>, ThreadId)>,
        limit: usize,
    ) -> StoreResult<Vec<Thread>> {
        self.send(|reply| StoreRequest::ArchivedBefore {
            cutoff,
            after,
            limit,
            reply,
        })
        .await
    }

    pub async fn list_projects(&self) -> StoreResult<Vec<Project>> {
        self.send(|reply| StoreRequest::ListProjects { reply })
            .await
    }

    pub async fn events_after(&self, sequence: i64, limit: usize) -> StoreResult<Vec<StoredEvent>> {
        self.send(|reply| StoreRequest::EventsAfter {
            sequence,
            limit,
            reply,
        })
        .await
    }

    pub async fn requeue_running_effects(&self) -> StoreResult<usize> {
        self.send(|reply| StoreRequest::RequeueRunningEffects { reply })
            .await
    }

    /// Whether any effect, such as an agent's turn, is under way.
    pub async fn has_running_effects(&self) -> StoreResult<bool> {
        self.send(|reply| StoreRequest::HasRunningEffects { reply })
            .await
    }

    pub async fn claim_effects(&self, limit: usize) -> StoreResult<Vec<OutboxEffect>> {
        self.send(|reply| StoreRequest::ClaimEffects { limit, reply })
            .await
    }

    pub async fn complete_effect(
        &self,
        effect_id: impl Into<String>,
        error: Option<String>,
    ) -> StoreResult<()> {
        self.send(|reply| StoreRequest::CompleteEffect {
            effect_id: effect_id.into(),
            error,
            reply,
        })
        .await
    }

    /// Returns a claimed effect to the queue unrun, for the claim rules to
    /// hold until whatever it waits on is done.
    pub async fn release_effect(&self, effect_id: impl Into<String>) -> StoreResult<()> {
        self.send(|reply| StoreRequest::ReleaseEffect {
            effect_id: effect_id.into(),
            reply,
        })
        .await
    }

    /// Drops the outbox history of a deleted thread once its last effect ran.
    pub async fn forget_finished_effects(&self, thread_id: ThreadId) -> StoreResult<()> {
        self.send(|reply| StoreRequest::ForgetFinishedEffects { thread_id, reply })
            .await
    }

    pub async fn upsert_project(&self, project: Project) -> StoreResult<()> {
        self.send(|reply| StoreRequest::UpsertProject { project, reply })
            .await
    }

    pub async fn get_project(&self, project_id: ProjectId) -> StoreResult<Option<Project>> {
        self.send(|reply| StoreRequest::GetProject { project_id, reply })
            .await
    }

    /// Commits every thread deletion and removes the project in one
    /// transaction, so a failure or crash keeps the whole project. Fails with
    /// [`StoreError::ProjectNotEmpty`] unless `deletions` remove every thread
    /// of the project. Returns `None` when the project does not exist; the
    /// outcome spans the sequences of the committed events.
    pub async fn delete_project(
        &self,
        project_id: ProjectId,
        deletions: Vec<(OrchestrationCommand, CommandDecision)>,
    ) -> StoreResult<Option<AppendOutcome>> {
        self.send(|reply| StoreRequest::DeleteProject {
            project_id,
            deletions,
            reply,
        })
        .await
    }
}

/// Lets one opener of `database` at a time set it up, until the file is
/// dropped. SQLite does not wait for another connection that is switching a new
/// database to WAL; it fails the statement as locked.
fn lock_setup(database: &Path) -> std::io::Result<File> {
    let mut name = database.as_os_str().to_owned();
    name.push(".setup-lock");
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(name)?;
    file.lock()?;
    Ok(file)
}

#[cfg(unix)]
fn protect_database(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match std::fs::set_permissions(name, std::fs::Permissions::from_mode(0o600)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn migrated(mut connection: Connection) -> StoreResult<Connection> {
    migrate(&mut connection)?;
    Ok(connection)
}

fn migrate(connection: &mut Connection) -> StoreResult<()> {
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    connection.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS schema_migrations (
          version INTEGER PRIMARY KEY,
          applied_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS events (
          sequence INTEGER PRIMARY KEY AUTOINCREMENT,
          event_id TEXT NOT NULL UNIQUE,
          command_id TEXT,
          thread_id TEXT NOT NULL,
          run_id TEXT,
          event_type TEXT NOT NULL,
          occurred_at TEXT NOT NULL,
          payload_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_events_thread_sequence ON events(thread_id, sequence);
        CREATE INDEX IF NOT EXISTS idx_events_command ON events(command_id);
        CREATE INDEX IF NOT EXISTS idx_events_type_sequence ON events(event_type, sequence);
        CREATE INDEX IF NOT EXISTS idx_message_events_run ON events(run_id, sequence) WHERE event_type='message.updated';

        CREATE TABLE IF NOT EXISTS command_receipts (
          command_id TEXT PRIMARY KEY,
          command_type TEXT NOT NULL,
          thread_id TEXT NOT NULL,
          status TEXT NOT NULL,
          error TEXT,
          first_sequence INTEGER NOT NULL,
          last_sequence INTEGER NOT NULL,
          completed_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_command_receipts_thread ON command_receipts(thread_id, completed_at);

        CREATE TABLE IF NOT EXISTS message_attachments (
          message_id TEXT NOT NULL REFERENCES projection_messages(message_id) ON DELETE CASCADE,
          ordinal INTEGER NOT NULL,
          size INTEGER NOT NULL,
          content BLOB NOT NULL,
          PRIMARY KEY (message_id, ordinal)
        );

        CREATE TABLE IF NOT EXISTS outbox_effects (
          effect_id TEXT PRIMARY KEY,
          command_id TEXT NOT NULL,
          thread_id TEXT NOT NULL,
          run_id TEXT,
          effect_type TEXT NOT NULL,
          status TEXT NOT NULL,
          input_json TEXT NOT NULL,
          created_at TEXT NOT NULL,
          started_at TEXT,
          completed_at TEXT,
          error TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_outbox_status_created ON outbox_effects(status, created_at);
        CREATE INDEX IF NOT EXISTS idx_outbox_thread ON outbox_effects(thread_id, created_at);
        CREATE INDEX IF NOT EXISTS idx_outbox_unfinished_run ON outbox_effects(thread_id, run_id, effect_type)
          WHERE status IN ('pending', 'running');
        CREATE UNIQUE INDEX IF NOT EXISTS idx_outbox_one_steer_per_run ON outbox_effects(run_id)
          WHERE effect_type='steer_provider_turn' AND status IN ('pending', 'running');

        CREATE TABLE IF NOT EXISTS projection_projects (
          project_id TEXT PRIMARY KEY,
          title TEXT NOT NULL,
          workspace_root TEXT NOT NULL,
          archived_at TEXT,
          created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL,
          payload_json TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS projection_threads (
          thread_id TEXT PRIMARY KEY,
          project_id TEXT NOT NULL,
          title TEXT NOT NULL,
          provider_instance_id TEXT NOT NULL,
          model TEXT,
          runtime_mode TEXT NOT NULL,
          interaction_mode TEXT NOT NULL,
          branch TEXT,
          worktree_path TEXT,
          archived_at TEXT,
          settled_at TEXT,
          created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL,
          payload_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_projection_threads_project ON projection_threads(project_id, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_projection_threads_updated ON projection_threads(updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_projection_threads_archived ON projection_threads(archived_at, thread_id)
          WHERE archived_at IS NOT NULL;

        CREATE TABLE IF NOT EXISTS projection_messages (
          message_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          run_id TEXT,
          role TEXT NOT NULL,
          status TEXT NOT NULL,
          text TEXT NOT NULL,
          created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL,
          payload_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_projection_messages_thread ON projection_messages(thread_id, created_at, message_id);
        CREATE INDEX IF NOT EXISTS idx_projection_messages_run ON projection_messages(run_id);

        CREATE TABLE IF NOT EXISTS projection_runs (
          run_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          ordinal INTEGER NOT NULL,
          status TEXT NOT NULL,
          trigger_message_id TEXT,
          created_at TEXT NOT NULL,
          started_at TEXT,
          completed_at TEXT,
          payload_json TEXT NOT NULL,
          UNIQUE(thread_id, ordinal)
        );
        CREATE INDEX IF NOT EXISTS idx_projection_runs_thread ON projection_runs(thread_id, ordinal);
        CREATE INDEX IF NOT EXISTS idx_projection_runs_trigger ON projection_runs(trigger_message_id);
        CREATE INDEX IF NOT EXISTS idx_projection_runs_active ON projection_runs(thread_id, status) WHERE completed_at IS NULL;

        CREATE TABLE IF NOT EXISTS projection_turn_items (
          item_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          run_id TEXT,
          ordinal INTEGER NOT NULL,
          kind TEXT NOT NULL,
          status TEXT NOT NULL,
          title TEXT,
          text TEXT,
          created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL,
          payload_json TEXT NOT NULL,
          UNIQUE(thread_id, ordinal)
        );
        CREATE INDEX IF NOT EXISTS idx_projection_items_thread ON projection_turn_items(thread_id, ordinal);
        CREATE INDEX IF NOT EXISTS idx_projection_items_run ON projection_turn_items(run_id, ordinal);

        CREATE TABLE IF NOT EXISTS projection_runtime_requests (
          request_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          run_id TEXT,
          kind TEXT NOT NULL,
          prompt TEXT NOT NULL,
          payload_json TEXT,
          created_at TEXT NOT NULL,
          resolved_at TEXT,
          decision TEXT,
          full_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_projection_requests_thread ON projection_runtime_requests(thread_id, created_at);
        CREATE INDEX IF NOT EXISTS idx_projection_requests_open ON projection_runtime_requests(thread_id) WHERE resolved_at IS NULL;

        CREATE TABLE IF NOT EXISTS projection_checkpoints (
          checkpoint_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          run_id TEXT NOT NULL,
          ordinal INTEGER NOT NULL,
          status TEXT NOT NULL,
          commit_id TEXT,
          created_at TEXT NOT NULL,
          payload_json TEXT NOT NULL,
          UNIQUE(thread_id, ordinal)
        );
        CREATE INDEX IF NOT EXISTS idx_projection_checkpoints_thread ON projection_checkpoints(thread_id, ordinal);

        CREATE TABLE IF NOT EXISTS projection_git_operations (
          operation_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          action TEXT NOT NULL,
          status TEXT NOT NULL,
          created_at TEXT NOT NULL,
          payload_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_projection_git_operations_thread ON projection_git_operations(thread_id, created_at);
        "#,
    )?;
    connection.execute(
        "INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES (1, ?1)",
        params![rfc3339(Utc::now())],
    )?;
    Ok(())
}

fn submitted_message(
    connection: &Connection,
    thread_id: &ThreadId,
    message_id: &MessageId,
    text: &str,
    attachments: &[Attachment],
) -> StoreResult<Option<AppendOutcome>> {
    // Compare against the message as first submitted: a queued follow-up may
    // have been edited since, and a retried send must still be a duplicate.
    let previous = connection
        .query_row(
            "SELECT message.thread_id,message.role,receipt.first_sequence,receipt.last_sequence,
                    COALESCE(event.payload_json,message.payload_json),event.payload_json IS NOT NULL
               FROM projection_messages message
               LEFT JOIN projection_runs run ON run.trigger_message_id=message.message_id
               LEFT JOIN events event ON event.run_id=run.run_id AND event.event_type='message.updated'
               LEFT JOIN command_receipts receipt ON receipt.command_id=event.command_id
              WHERE message.message_id=?1 ORDER BY event.sequence LIMIT 1",
            params![message_id.as_str()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, bool>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((thread, role, first_sequence, last_sequence, json, from_event)) = previous else {
        return Ok(None);
    };
    let original = if from_event {
        match serde_json::from_str::<DomainEvent>(&json)?.kind {
            DomainEventKind::MessageUpdated { message } => message,
            _ => return Err(StoreError::MessageIdConflict),
        }
    } else {
        serde_json::from_str::<Message>(&json)?
    };
    match (first_sequence, last_sequence) {
        (Some(first_sequence), Some(last_sequence))
            if thread == thread_id.as_str()
                && role == "\"user\""
                && original.text == text
                && original.attachments == attachments =>
        {
            Ok(Some(AppendOutcome {
                duplicate: true,
                first_sequence,
                last_sequence,
            }))
        }
        _ => Err(StoreError::MessageIdConflict),
    }
}

fn append_command(
    connection: &mut Connection,
    command: &OrchestrationCommand,
    decision: &CommandDecision,
    files: &[Vec<u8>],
) -> StoreResult<AppendOutcome> {
    // Take the write lock before reading. A transaction that starts by reading
    // fails at once, without waiting, if another connection writes first.
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let outcome = append_command_tx(&tx, command, decision, files)?;
    tx.commit()?;
    Ok(outcome)
}

fn append_command_tx(
    tx: &rusqlite::Transaction<'_>,
    command: &OrchestrationCommand,
    decision: &CommandDecision,
    files: &[Vec<u8>],
) -> StoreResult<AppendOutcome> {
    let command_id = command.command_id().to_string();
    if let Some((first, last)) = tx
        .query_row(
            "SELECT first_sequence,last_sequence FROM command_receipts WHERE command_id=?1",
            params![command_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()?
    {
        return Ok(AppendOutcome {
            duplicate: true,
            first_sequence: first,
            last_sequence: last,
        });
    }

    let mut first_sequence = 0_i64;
    let mut last_sequence = 0_i64;
    for event in &decision.events {
        let event_type = event_type(&event.kind).to_owned();
        let payload_json = serde_json::to_string(event)?;
        tx.execute(
            "INSERT INTO events(event_id,command_id,thread_id,run_id,event_type,occurred_at,payload_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                event.id.to_string(),
                command_id,
                event.thread_id.to_string(),
                event.run_id.as_ref().map(ToString::to_string),
                event_type,
                rfc3339(event.occurred_at),
                payload_json,
            ],
        )?;
        let sequence = tx.last_insert_rowid();
        if first_sequence == 0 {
            first_sequence = sequence;
        }
        last_sequence = sequence;
        apply_projection(tx, event)?;
    }

    let submitted = command
        .submitted_message()
        .filter(|(_, _, attachments)| !attachments.is_empty());
    match (submitted, files.is_empty()) {
        (Some((message_id, _, attachments)), false) => {
            if attachments.len() != files.len()
                || attachments
                    .iter()
                    .zip(files)
                    .any(|(meta, file)| meta.size != file.len())
            {
                return Err(StoreError::InvalidAttachments);
            }
            let used: i64 = tx.query_row(
                "SELECT COALESCE(SUM(size), 0) FROM message_attachments",
                [],
                |row| row.get(0),
            )?;
            if used + files.iter().map(|file| file.len() as i64).sum::<i64>() > 1024 * 1024 * 1024 {
                return Err(StoreError::AttachmentQuota);
            }
            for (index, file) in files.iter().enumerate() {
                tx.execute(
                    "INSERT INTO message_attachments(message_id,ordinal,size,content) VALUES (?1,?2,?3,?4)",
                    params![message_id.as_str(), index as i64, file.len() as i64, file],
                )?;
            }
        }
        (None, true) => {}
        _ => return Err(StoreError::InvalidAttachments),
    }

    for effect in &decision.effects {
        let (run_id, effect_type) = match effect {
            EffectIntent::OpenProviderSession { .. } => (None, "open_provider_session"),
            EffectIntent::StartProviderTurn { run_id, .. } => {
                (Some(run_id.to_string()), "start_provider_turn")
            }
            EffectIntent::SteerProviderTurn { run_id, .. } => {
                (Some(run_id.to_string()), "steer_provider_turn")
            }
            EffectIntent::InterruptProviderTurn { run_id, .. } => {
                (Some(run_id.to_string()), "interrupt_provider_turn")
            }
            EffectIntent::CaptureCheckpoint { run_id, .. } => {
                (Some(run_id.to_string()), "capture_checkpoint")
            }
            EffectIntent::GenerateThreadTitle { .. } => (None, "generate_thread_title"),
            EffectIntent::CloseProviderSession { .. } => (None, "close_provider_session"),
            EffectIntent::DeleteThreadFiles { .. } => (None, "delete_thread_files"),
            EffectIntent::RunGitOperation { .. } => (None, "run_git_operation"),
            EffectIntent::RevertFiles { .. } => (None, "revert_files"),
            EffectIntent::StopSubAgent { run_id, .. } => {
                (Some(run_id.to_string()), "stop_sub_agent")
            }
            EffectIntent::MessageSubAgent { run_id, .. } => {
                (Some(run_id.to_string()), "message_sub_agent")
            }
            EffectIntent::DeliverUserInput { run_id, .. } => {
                (Some(run_id.to_string()), "deliver_user_input")
            }
        };
        let thread_id = match effect {
            EffectIntent::OpenProviderSession { thread_id }
            | EffectIntent::StartProviderTurn { thread_id, .. }
            | EffectIntent::SteerProviderTurn { thread_id, .. }
            | EffectIntent::InterruptProviderTurn { thread_id, .. }
            | EffectIntent::CaptureCheckpoint { thread_id, .. }
            | EffectIntent::GenerateThreadTitle { thread_id, .. }
            | EffectIntent::CloseProviderSession { thread_id, .. }
            | EffectIntent::DeleteThreadFiles { thread_id, .. }
            | EffectIntent::DeliverUserInput { thread_id, .. }
            | EffectIntent::RevertFiles { thread_id, .. }
            | EffectIntent::StopSubAgent { thread_id, .. }
            | EffectIntent::MessageSubAgent { thread_id, .. }
            | EffectIntent::RunGitOperation { thread_id, .. } => thread_id.to_string(),
        };
        tx.execute(
            "INSERT INTO outbox_effects(effect_id,command_id,thread_id,run_id,effect_type,status,input_json,created_at)
             VALUES (?1,?2,?3,?4,?5,'pending',?6,?7)
             ON CONFLICT(run_id) WHERE effect_type='steer_provider_turn' AND status IN ('pending','running') DO NOTHING",
            params![
                uuid::Uuid::new_v4().simple().to_string(),
                command_id,
                thread_id,
                run_id,
                effect_type,
                serde_json::to_string(effect)?,
                rfc3339(Utc::now()),
            ],
        )?;
    }

    let completed_at = rfc3339(Utc::now());
    tx.execute(
        "INSERT INTO command_receipts(command_id,command_type,thread_id,status,first_sequence,last_sequence,completed_at)
         VALUES (?1,?2,?3,'accepted',?4,?5,?6)",
        params![
            command_id,
            command.command_type(),
            command_thread_id(command).to_string(),
            first_sequence,
            last_sequence,
            completed_at,
        ],
    )?;
    Ok(AppendOutcome {
        duplicate: false,
        first_sequence,
        last_sequence,
    })
}

fn delete_project(
    connection: &mut Connection,
    project_id: &ProjectId,
    deletions: &[(OrchestrationCommand, CommandDecision)],
) -> StoreResult<Option<AppendOutcome>> {
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get_project(&tx, project_id)?.is_none() {
        return Ok(None);
    }
    let mut outcome = AppendOutcome {
        duplicate: false,
        first_sequence: 0,
        last_sequence: 0,
    };
    for (command, decision) in deletions {
        let appended = append_command_tx(&tx, command, decision, &[])?;
        if outcome.first_sequence == 0 {
            outcome.first_sequence = appended.first_sequence;
        }
        outcome.last_sequence = outcome.last_sequence.max(appended.last_sequence);
    }
    let remaining: i64 = tx.query_row(
        "SELECT COUNT(*) FROM projection_threads WHERE project_id=?1",
        params![project_id.as_str()],
        |row| row.get(0),
    )?;
    if remaining > 0 {
        return Err(StoreError::ProjectNotEmpty);
    }
    tx.execute(
        "DELETE FROM projection_projects WHERE project_id=?1",
        params![project_id.as_str()],
    )?;
    tx.commit()?;
    Ok(Some(outcome))
}

fn command_thread_id(command: &OrchestrationCommand) -> &ThreadId {
    command.thread_id()
}

fn event_type(kind: &DomainEventKind) -> &'static str {
    match kind {
        DomainEventKind::ThreadCreated { .. } => "thread.created",
        DomainEventKind::ThreadUpdated { .. } => "thread.updated",
        DomainEventKind::MessageUpdated { .. } => "message.updated",
        DomainEventKind::RunUpdated { .. } => "run.updated",
        DomainEventKind::TurnItemUpdated { .. } => "turn-item.updated",
        DomainEventKind::RuntimeRequestUpdated { .. } => "runtime-request.updated",
        DomainEventKind::CheckpointUpdated { .. } => "checkpoint.updated",
        DomainEventKind::GitOperationUpdated { .. } => "git-operation.updated",
        DomainEventKind::ThreadDeleted => "thread.deleted",
    }
}

fn apply_projection(tx: &rusqlite::Transaction<'_>, event: &DomainEvent) -> StoreResult<()> {
    match &event.kind {
        DomainEventKind::ThreadCreated { thread } | DomainEventKind::ThreadUpdated { thread } => {
            upsert_thread_tx(tx, thread)?;
        }
        DomainEventKind::MessageUpdated { message } => upsert_message_tx(tx, message)?,
        DomainEventKind::RunUpdated { run } => upsert_run_tx(tx, run)?,
        DomainEventKind::TurnItemUpdated { item } => upsert_item_tx(tx, item)?,
        DomainEventKind::RuntimeRequestUpdated { request } => {
            upsert_runtime_request_tx(tx, request)?
        }
        DomainEventKind::CheckpointUpdated { checkpoint } => upsert_checkpoint_tx(tx, checkpoint)?,
        DomainEventKind::GitOperationUpdated { operation } => {
            upsert_git_operation_tx(tx, operation)?
        }
        DomainEventKind::ThreadDeleted => delete_thread_tx(tx, event)?,
    }
    Ok(())
}

/// Removes everything recorded for a thread except the deletion event itself,
/// which tells clients that replay the log to drop the thread. Attachment
/// bytes go with their messages. Unfinished effects stay so the outbox can
/// finish them and run file cleanup after them.
fn delete_thread_tx(tx: &rusqlite::Transaction<'_>, event: &DomainEvent) -> StoreResult<()> {
    let thread_id = event.thread_id.as_str();
    for table in [
        "projection_messages",
        "projection_runs",
        "projection_turn_items",
        "projection_runtime_requests",
        "projection_checkpoints",
        "projection_git_operations",
        "projection_threads",
        "command_receipts",
    ] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE thread_id=?1"),
            params![thread_id],
        )?;
    }
    tx.execute(
        "DELETE FROM events WHERE thread_id=?1 AND event_id<>?2",
        params![thread_id, event.id.to_string()],
    )?;
    forget_finished_effects(tx, &event.thread_id)
}

fn forget_finished_effects(connection: &Connection, thread_id: &ThreadId) -> StoreResult<()> {
    connection.execute(
        "DELETE FROM outbox_effects WHERE thread_id=?1 AND status NOT IN ('pending','running')",
        params![thread_id.as_str()],
    )?;
    Ok(())
}

fn upsert_project(connection: &mut Connection, project: &Project) -> StoreResult<()> {
    connection.execute(
        "INSERT INTO projection_projects(project_id,title,workspace_root,archived_at,created_at,updated_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(project_id) DO UPDATE SET title=excluded.title,workspace_root=excluded.workspace_root,
           archived_at=excluded.archived_at,updated_at=excluded.updated_at,payload_json=excluded.payload_json",
        params![
            project.id.to_string(), project.title, project.workspace_root,
            project.archived_at.map(rfc3339), rfc3339(project.created_at), rfc3339(project.updated_at), serde_json::to_string(project)?
        ],
    )?;
    Ok(())
}

fn get_project(connection: &Connection, project_id: &ProjectId) -> StoreResult<Option<Project>> {
    let payload = connection
        .query_row(
            "SELECT payload_json FROM projection_projects WHERE project_id=?1",
            params![project_id.to_string()],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    payload
        .map(|payload| serde_json::from_str(&payload).map_err(StoreError::from))
        .transpose()
}

fn upsert_thread_tx(tx: &rusqlite::Transaction<'_>, thread: &Thread) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_threads(thread_id,project_id,title,provider_instance_id,model,runtime_mode,interaction_mode,branch,worktree_path,archived_at,settled_at,created_at,updated_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
         ON CONFLICT(thread_id) DO UPDATE SET title=excluded.title,provider_instance_id=excluded.provider_instance_id,
           model=excluded.model,runtime_mode=excluded.runtime_mode,interaction_mode=excluded.interaction_mode,branch=excluded.branch,
           worktree_path=excluded.worktree_path,archived_at=excluded.archived_at,settled_at=excluded.settled_at,
           updated_at=excluded.updated_at,payload_json=excluded.payload_json",
        params![
            thread.id.to_string(), thread.project_id.to_string(), thread.title,
            thread.model_selection.provider_instance_id, thread.model_selection.model,
            serde_json::to_string(&thread.runtime_mode)?, serde_json::to_string(&thread.interaction_mode)?,
            thread.branch, thread.worktree_path, thread.archived_at.map(rfc3339), thread.settled_at.map(rfc3339),
            rfc3339(thread.created_at), rfc3339(thread.updated_at), serde_json::to_string(thread)?
        ],
    )?;
    Ok(())
}

fn upsert_message_tx(tx: &rusqlite::Transaction<'_>, message: &Message) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_messages(message_id,thread_id,run_id,role,status,text,created_at,updated_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(message_id) DO UPDATE SET run_id=excluded.run_id,role=excluded.role,status=excluded.status,
           text=excluded.text,updated_at=excluded.updated_at,payload_json=excluded.payload_json",
        params![
            message.id.to_string(), message.thread_id.to_string(), message.run_id.as_ref().map(ToString::to_string),
            serde_json::to_string(&message.role)?, serde_json::to_string(&message.status)?, message.text,
            rfc3339(message.created_at), rfc3339(message.updated_at), serde_json::to_string(message)?
        ],
    )?;
    Ok(())
}

fn upsert_run_tx(tx: &rusqlite::Transaction<'_>, run: &Run) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_runs(run_id,thread_id,ordinal,status,trigger_message_id,created_at,started_at,completed_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(run_id) DO UPDATE SET ordinal=excluded.ordinal,status=excluded.status,trigger_message_id=excluded.trigger_message_id,
           started_at=excluded.started_at,completed_at=excluded.completed_at,payload_json=excluded.payload_json",
        params![
            run.id.to_string(), run.thread_id.to_string(), run.ordinal, serde_json::to_string(&run.status)?,
            run.trigger_message_id.as_ref().map(ToString::to_string), rfc3339(run.created_at),
            run.started_at.map(rfc3339), run.completed_at.map(rfc3339), serde_json::to_string(run)?
        ],
    )?;
    Ok(())
}

fn upsert_item_tx(tx: &rusqlite::Transaction<'_>, item: &TurnItem) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_turn_items(item_id,thread_id,run_id,ordinal,kind,status,title,text,created_at,updated_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT(item_id) DO UPDATE SET run_id=excluded.run_id,ordinal=excluded.ordinal,kind=excluded.kind,status=excluded.status,title=excluded.title,
           text=excluded.text,updated_at=excluded.updated_at,payload_json=excluded.payload_json",
        params![
            item.id.to_string(), item.thread_id.to_string(), item.run_id.as_ref().map(ToString::to_string), item.ordinal,
            serde_json::to_string(&item.kind)?, serde_json::to_string(&item.status)?, item.title, item.text,
            rfc3339(item.created_at), rfc3339(item.updated_at), serde_json::to_string(item)?
        ],
    )?;
    Ok(())
}

fn upsert_runtime_request_tx(
    tx: &rusqlite::Transaction<'_>,
    request: &RuntimeRequest,
) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_runtime_requests(request_id,thread_id,run_id,kind,prompt,payload_json,created_at,resolved_at,decision,full_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
         ON CONFLICT(request_id) DO UPDATE SET resolved_at=excluded.resolved_at,decision=excluded.decision,full_json=excluded.full_json",
        params![
            request.id.to_string(), request.thread_id.to_string(), request.run_id.as_ref().map(ToString::to_string),
            serde_json::to_string(&request.kind)?, request.prompt,
            request.payload.as_ref().map(serde_json::to_string).transpose()?,
            rfc3339(request.created_at), request.resolved_at.map(rfc3339),
            request.decision.as_ref().map(serde_json::to_string).transpose()?,
            serde_json::to_string(request)?
        ],
    )?;
    Ok(())
}

fn upsert_checkpoint_tx(
    tx: &rusqlite::Transaction<'_>,
    checkpoint: &Checkpoint,
) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_checkpoints(checkpoint_id,thread_id,run_id,ordinal,status,commit_id,created_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(checkpoint_id) DO UPDATE SET status=excluded.status,commit_id=excluded.commit_id,payload_json=excluded.payload_json",
        params![
            checkpoint.id.to_string(), checkpoint.thread_id.to_string(), checkpoint.run_id.to_string(),
            checkpoint.ordinal, serde_json::to_string(&checkpoint.status)?, checkpoint.commit_id,
            rfc3339(checkpoint.created_at), serde_json::to_string(checkpoint)?
        ],
    )?;
    Ok(())
}

fn upsert_git_operation_tx(
    tx: &rusqlite::Transaction<'_>,
    operation: &GitOperation,
) -> StoreResult<()> {
    let action = match operation.action {
        GitAction::Commit { .. } => "commit",
        GitAction::Push => "push",
        GitAction::CreatePullRequest { .. } => "create-pull-request",
    };
    tx.execute(
        "INSERT INTO projection_git_operations(operation_id,thread_id,action,status,created_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6)
         ON CONFLICT(operation_id) DO UPDATE SET status=excluded.status,payload_json=excluded.payload_json",
        params![
            operation.id.to_string(), operation.thread_id.to_string(), action,
            serde_json::to_string(&operation.status)?, rfc3339(operation.created_at),
            serde_json::to_string(operation)?
        ],
    )?;
    Ok(())
}

fn get_thread(connection: &Connection, thread_id: &ThreadId) -> StoreResult<Option<Thread>> {
    let thread_payload: Option<String> = connection
        .query_row(
            "SELECT payload_json FROM projection_threads WHERE thread_id=?1",
            params![thread_id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(thread_payload
        .map(|payload| serde_json::from_str(&payload))
        .transpose()?)
}

fn load_thread(connection: &Connection, thread_id: &ThreadId) -> StoreResult<ThreadState> {
    let thread = get_thread(connection, thread_id)?;

    let mut statement = connection.prepare("SELECT payload_json FROM projection_messages WHERE thread_id=?1 ORDER BY created_at,message_id")?;
    let messages = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<Message>, _>>()?;

    let mut statement = connection
        .prepare("SELECT payload_json FROM projection_runs WHERE thread_id=?1 ORDER BY ordinal")?;
    let runs = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<Run>, _>>()?;

    let mut statement = connection.prepare(
        "SELECT payload_json FROM projection_turn_items WHERE thread_id=?1 ORDER BY ordinal",
    )?;
    let turn_items = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<TurnItem>, _>>()?;

    let mut statement = connection.prepare(
        "SELECT full_json FROM projection_runtime_requests WHERE thread_id=?1 ORDER BY created_at,request_id",
    )?;
    let runtime_requests = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<RuntimeRequest>, _>>()?;

    let mut statement = connection.prepare(
        "SELECT payload_json FROM projection_checkpoints WHERE thread_id=?1 ORDER BY ordinal",
    )?;
    let checkpoints = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<Checkpoint>, _>>()?;

    let mut statement = connection.prepare(
        "SELECT payload_json FROM projection_git_operations WHERE thread_id=?1 ORDER BY created_at,operation_id",
    )?;
    let git_operations = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<GitOperation>, _>>()?;

    Ok(ThreadState {
        thread,
        messages,
        runs,
        turn_items,
        runtime_requests,
        checkpoints,
        git_operations,
    })
}

fn list_threads(connection: &Connection) -> StoreResult<Vec<Thread>> {
    let mut statement = connection
        .prepare("SELECT payload_json FROM projection_threads ORDER BY updated_at DESC")?;
    statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload).map_err(StoreError::from))
        .collect()
}

fn archived_before(
    connection: &Connection,
    cutoff: DateTime<Utc>,
    after: Option<(DateTime<Utc>, ThreadId)>,
    limit: usize,
) -> StoreResult<Vec<Thread>> {
    // Timestamps share one fixed-width UTC format, so text order is time order.
    let mut statement = connection.prepare(
        "SELECT payload_json FROM projection_threads
          WHERE archived_at IS NOT NULL AND archived_at<=?1 AND (archived_at,thread_id)>(?2,?3)
          ORDER BY archived_at,thread_id LIMIT ?4",
    )?;
    let (after_time, after_id) = after
        .map(|(time, id)| (rfc3339(time), id.to_string()))
        .unwrap_or_default();
    statement
        .query_map(
            params![rfc3339(cutoff), after_time, after_id, limit as i64],
            |row| row.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload).map_err(StoreError::from))
        .collect()
}

fn list_projects(connection: &Connection) -> StoreResult<Vec<Project>> {
    let mut statement = connection
        .prepare("SELECT payload_json FROM projection_projects ORDER BY updated_at DESC")?;
    statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload).map_err(StoreError::from))
        .collect()
}

fn events_after(
    connection: &Connection,
    sequence: i64,
    limit: usize,
) -> StoreResult<Vec<StoredEvent>> {
    let mut statement = connection.prepare(
        "SELECT sequence,payload_json FROM events WHERE sequence>?1 ORDER BY sequence LIMIT ?2",
    )?;
    statement
        .query_map(params![sequence, limit as i64], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|(sequence, payload)| {
            Ok(StoredEvent {
                sequence,
                event: serde_json::from_str(&payload)?,
            })
        })
        .collect()
}

fn claim_effects(connection: &mut Connection, limit: usize) -> StoreResult<Vec<OutboxEffect>> {
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rows = {
        let mut statement = tx.prepare(
            // A turn owns the thread through provider cleanup and checkpoint capture.
            // Interrupts are eligible alongside the turn they are stopping.
            "SELECT job.effect_id,job.thread_id,job.run_id,job.input_json
               FROM outbox_effects job LEFT JOIN projection_runs run ON run.run_id=job.run_id
               LEFT JOIN projection_threads thread ON thread.thread_id=job.thread_id
              WHERE job.status='pending'
                AND (job.effect_type <> 'start_provider_turn' OR run.status <> '\"queued\"'
                     OR COALESCE(json_extract(thread.payload_json,'$.queue_paused'),0)=0)
                AND (job.effect_type <> 'start_provider_turn' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects closing WHERE closing.thread_id=job.thread_id
                    AND closing.effect_type='close_provider_session' AND closing.status IN ('pending','running')
                ))
                AND (job.effect_type <> 'start_provider_turn' OR run.status <> '\"queued\"' OR NOT EXISTS (
                  SELECT 1 FROM projection_git_operations git WHERE git.thread_id=job.thread_id
                    AND git.action='commit' AND git.status IN ('\"pending\"','\"running\"')
                ))
                -- Turns wait for files being reverted, and a revert waits for
                -- the last turn's snapshot.
                AND (job.effect_type <> 'start_provider_turn' OR run.status <> '\"queued\"' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects revert WHERE revert.thread_id=job.thread_id
                    AND revert.effect_type='revert_files' AND revert.status IN ('pending','running')
                ))
                AND (job.effect_type <> 'revert_files' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects capture WHERE capture.thread_id=job.thread_id
                    AND capture.effect_type='capture_checkpoint' AND capture.status IN ('pending','running')
                ))
                AND (job.effect_type NOT IN ('start_provider_turn','capture_checkpoint') OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects earlier JOIN projection_runs prior ON prior.run_id=earlier.run_id
                   WHERE earlier.thread_id=job.thread_id AND earlier.status IN ('pending','running')
                     AND (earlier.effect_type='steer_provider_turn' OR (
                       earlier.effect_type IN ('start_provider_turn','interrupt_provider_turn','capture_checkpoint')
                       AND (prior.ordinal < run.ordinal OR (prior.ordinal = run.ordinal AND job.effect_type='capture_checkpoint'))
                     ))
                     AND earlier.effect_id <> job.effect_id
                ))
                AND (job.effect_type <> 'delete_thread_files' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects earlier WHERE earlier.thread_id=job.thread_id
                    AND earlier.status IN ('pending','running') AND earlier.effect_id <> job.effect_id
                ))
                AND (job.effect_type <> 'steer_provider_turn' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects earlier JOIN projection_runs prior ON prior.run_id=earlier.run_id
                   WHERE earlier.thread_id=job.thread_id AND earlier.status IN ('pending','running')
                     AND earlier.effect_type='steer_provider_turn' AND prior.ordinal < run.ordinal
                ))
                -- Messages reach each sub-agent in the order they were written.
                AND (job.effect_type <> 'message_sub_agent' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects earlier WHERE earlier.thread_id=job.thread_id
                    AND earlier.effect_type='message_sub_agent' AND earlier.status IN ('pending','running')
                    AND json_extract(earlier.input_json,'$.item_id')=json_extract(job.input_json,'$.item_id')
                    AND earlier.rowid < job.rowid
                ))
              ORDER BY job.created_at,job.rowid LIMIT ?1",
        )?;
        statement
            .query_map(params![limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut effects = Vec::with_capacity(rows.len());
    for (effect_id, thread_id, run_id, input_json) in rows {
        tx.execute(
            "UPDATE outbox_effects SET status='running',started_at=?2 WHERE effect_id=?1",
            params![effect_id, rfc3339(Utc::now())],
        )?;
        effects.push(OutboxEffect {
            effect_id,
            thread_id: thread_id
                .parse()
                .map_err(|_| StoreError::InvalidId(thread_id.clone()))?,
            run_id: run_id
                .map(|id| id.parse().map_err(|_| StoreError::InvalidId(id.clone())))
                .transpose()?,
            status: "running".to_owned(),
            intent: serde_json::from_str(&input_json)?,
        });
    }
    tx.commit()?;
    Ok(effects)
}

fn has_running_effects(connection: &Connection) -> StoreResult<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM outbox_effects WHERE status='running')",
        [],
        |row| row.get(0),
    )?)
}

fn requeue_running_effects(connection: &mut Connection) -> StoreResult<usize> {
    let count = connection.execute(
        "UPDATE outbox_effects SET status='pending',started_at=NULL WHERE status='running'",
        [],
    )?;
    Ok(count)
}

fn release_effect(connection: &mut Connection, effect_id: &str) -> StoreResult<()> {
    connection.execute(
        "UPDATE outbox_effects SET status='pending',started_at=NULL
          WHERE effect_id=?1 AND status='running'",
        params![effect_id],
    )?;
    Ok(())
}

fn complete_effect(
    connection: &mut Connection,
    effect_id: &str,
    error: Option<&str>,
) -> StoreResult<()> {
    connection.execute(
        "UPDATE outbox_effects SET status=?2,completed_at=?3,error=?4 WHERE effect_id=?1",
        params![
            effect_id,
            if error.is_some() {
                "failed"
            } else {
                "completed"
            },
            rfc3339(Utc::now()),
            error
        ],
    )?;
    Ok(())
}

fn rfc3339(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Micros, true)
}
