use super::{AttachmentUpgrade, MessageMatches};
use chrono::{DateTime, Utc};
use meridian_core::domain::{Attachment, Checkpoint, Project, Run, Thread, ThreadState};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, DomainEvent, EffectIntent, OrchestrationCommand,
};
use meridian_core::search::SearchQuery;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use tokio::sync::oneshot;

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
    #[error("thread already exists")]
    ThreadExists,
    #[error("command ID is already in use for a different operation")]
    CommandIdConflict,
    #[error("message ID is already in use")]
    MessageIdConflict,
    #[error("attachment storage is full (1 GiB per Meridian database)")]
    AttachmentQuota,
    #[error("attachment bytes do not match the message")]
    InvalidAttachments,
    #[error("a saved attachment did not survive being moved, so it was left where it was")]
    AttachmentNotMoved,
    #[error("project still has threads that were not deleted with it")]
    ProjectNotEmpty,
}

pub(super) type StoreResult<T> = Result<T, StoreError>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppendOutcome {
    pub duplicate: bool,
    pub first_sequence: i64,
    pub last_sequence: i64,
    pub mislabeled: Vec<MessageId>,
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

pub(super) enum StoreRequest {
    Append {
        command: Box<OrchestrationCommand>,
        decision: Box<CommandDecision>,
        files: Vec<Vec<u8>>,
        reply: oneshot::Sender<StoreResult<AppendOutcome>>,
    },
    Receipt {
        command: Box<OrchestrationCommand>,
        reply: oneshot::Sender<StoreResult<Option<AppendOutcome>>>,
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
    UnusedAttachments {
        hashes: HashSet<String>,
        reply: oneshot::Sender<StoreResult<HashSet<String>>>,
    },
    UpgradeNextAttachment {
        reply: oneshot::Sender<StoreResult<AttachmentUpgrade>>,
    },
    ListThreads {
        reply: oneshot::Sender<StoreResult<Vec<Thread>>>,
    },
    RevertHistory {
        thread_id: ThreadId,
        reply: oneshot::Sender<StoreResult<(Vec<Run>, Vec<Checkpoint>)>>,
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
