mod append;
mod attachments;
mod database_file;
mod deletion;
mod effects;
mod migrations;
mod projections;
mod protocol;
mod search;
mod streamed;

use append::append_command_tx;
pub use attachments::AttachmentUpgrade;
use attachments::{attachment_bytes, unused_attachments, upgrade_next};
use chrono::{DateTime, SecondsFormat, Utc};
use database_file::{lock_setup, protect_database};
use deletion::{delete_project, forget_finished_effects};
use effects::{
    claim_effects, complete_effect, has_running_effects, release_effect, requeue_running_effects,
};
use meridian_core::domain::{Attachment, Checkpoint, Message, Project, Run, Thread, ThreadState};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, DomainEvent, DomainEventKind, OrchestrationCommand,
};
use migrations::migrated;
use projections::{
    archived_before, events_after, get_project, get_thread, list_projects, list_threads,
    load_thread, revert_history, upsert_project,
};
pub use protocol::{AppendOutcome, OutboxEffect, StoreError, StoredEvent};
use protocol::{StoreRequest, StoreResult};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, TransactionBehavior, params};
pub use search::{MessageMatch, MessageMatches};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Semaphore, mpsc, oneshot};

#[derive(Clone)]
pub struct Store {
    tx: mpsc::Sender<StoreRequest>,
    path: Option<PathBuf>,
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
                StoreRequest::Receipt { command, reply } => {
                    let _ = reply.send(append::receipt(connection, &command));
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
                    let _ = reply.send(attachment_bytes(connection, &message_id, index));
                }
                StoreRequest::UnusedAttachments { hashes, reply } => {
                    let _ = reply.send(unused_attachments(connection, hashes));
                }
                StoreRequest::UpgradeNextAttachment { reply } => {
                    let _ = reply.send(upgrade_next(connection));
                }
                StoreRequest::ListThreads { reply } => {
                    let _ = reply.send(list_threads(connection));
                }
                StoreRequest::RevertHistory { thread_id, reply } => {
                    let _ = reply.send(revert_history(connection, &thread_id));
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

    #[expect(clippy::disallowed_methods)]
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

    pub async fn revert_history(
        &self,
        thread_id: ThreadId,
    ) -> StoreResult<(Vec<Run>, Vec<Checkpoint>)> {
        self.send(|reply| StoreRequest::RevertHistory { thread_id, reply })
            .await
    }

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

    pub async fn release_effect(&self, effect_id: impl Into<String>) -> StoreResult<()> {
        self.send(|reply| StoreRequest::ReleaseEffect {
            effect_id: effect_id.into(),
            reply,
        })
        .await
    }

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

fn submitted_message(
    connection: &Connection,
    thread_id: &ThreadId,
    message_id: &MessageId,
    text: &str,
    attachments: &[Attachment],
) -> StoreResult<Option<AppendOutcome>> {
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
                ..AppendOutcome::default()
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
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let outcome = append_command_tx(&tx, command, decision, files)?;
    tx.commit()?;
    Ok(outcome)
}

fn command_thread_id(command: &OrchestrationCommand) -> &ThreadId {
    command.thread_id()
}

fn rfc3339(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Micros, true)
}
