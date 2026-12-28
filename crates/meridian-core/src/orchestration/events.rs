use crate::domain::{
    Checkpoint, Message, Run, RunStatus, RuntimeRequest, Thread, ThreadState, TurnItem,
    TurnItemKind,
};
use crate::git::GitOperation;
use crate::ids::{
    CheckpointId, EventId, GitOperationId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId,
    TurnItemId,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TerminalRunStatus {
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteerOutcome {
    Delivered,
    Queue,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubAgentMessageOutcome {
    Delivered,
    Refused(String),
    Unconfirmed(String),
}

impl From<TerminalRunStatus> for RunStatus {
    fn from(value: TerminalRunStatus) -> Self {
        match value {
            TerminalRunStatus::Completed => Self::Completed,
            TerminalRunStatus::Failed => Self::Failed,
            TerminalRunStatus::Cancelled => Self::Cancelled,
            TerminalRunStatus::Interrupted => Self::Interrupted,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DomainEventKind {
    ThreadCreated { thread: Thread },
    ThreadUpdated { thread: Thread },
    MessageUpdated { message: Message },
    RunUpdated { run: Run },
    TurnItemUpdated { item: TurnItem },
    RuntimeRequestUpdated { request: RuntimeRequest },
    CheckpointUpdated { checkpoint: Checkpoint },
    GitOperationUpdated { operation: GitOperation },
    ThreadDeleted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DomainEvent {
    pub id: EventId,
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    pub occurred_at: DateTime<Utc>,
    #[serde(flatten)]
    pub kind: DomainEventKind,
}

impl DomainEvent {
    pub(super) fn new(
        thread_id: ThreadId,
        run_id: Option<RunId>,
        occurred_at: DateTime<Utc>,
        kind: DomainEventKind,
    ) -> Self {
        Self {
            id: EventId::new(),
            thread_id,
            run_id,
            occurred_at,
            kind,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EffectIntent {
    OpenProviderSession {
        thread_id: ThreadId,
    },
    StartProviderTurn {
        thread_id: ThreadId,
        run_id: RunId,
        message_id: MessageId,
    },
    SteerProviderTurn {
        thread_id: ThreadId,
        run_id: RunId,
        target_run_id: RunId,
        message_id: MessageId,
    },
    InterruptProviderTurn {
        thread_id: ThreadId,
        run_id: RunId,
    },
    DeliverUserInput {
        thread_id: ThreadId,
        run_id: RunId,
        request_id: RuntimeRequestId,
    },
    CaptureCheckpoint {
        thread_id: ThreadId,
        run_id: RunId,
    },
    GenerateThreadTitle {
        thread_id: ThreadId,
        revision: u32,
    },
    CloseProviderSession {
        thread_id: ThreadId,
        provider_instance_id: String,
    },
    PinForkFiles {
        thread_id: ThreadId,
        fork_id: ThreadId,
        project_id: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        in_project: bool,
    },
    DeleteThreadFiles {
        thread_id: ThreadId,
        project_id: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree_path: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachment_message_ids: Vec<MessageId>,
    },
    RevertFiles {
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
    },
    StopSubAgent {
        thread_id: ThreadId,
        run_id: RunId,
        item_id: TurnItemId,
    },
    MessageSubAgent {
        thread_id: ThreadId,
        run_id: RunId,
        item_id: TurnItemId,
        message_id: TurnItemId,
    },
    RunGitOperation {
        thread_id: ThreadId,
        operation_id: GitOperationId,
    },
}

impl ThreadState {
    pub fn apply(&mut self, event: &DomainEvent) {
        if self
            .thread
            .as_ref()
            .is_some_and(|thread| thread.id != event.thread_id)
        {
            return;
        }
        match &event.kind {
            DomainEventKind::ThreadCreated { thread }
            | DomainEventKind::ThreadUpdated { thread } => {
                self.thread = Some(thread.clone());
            }
            DomainEventKind::MessageUpdated { message } => {
                upsert_by(&mut self.messages, message, |item| &item.id);
            }
            DomainEventKind::RunUpdated { run } => upsert_by(&mut self.runs, run, |item| &item.id),
            DomainEventKind::TurnItemUpdated { item } => {
                let moved = item.kind == TurnItemKind::UserMessage
                    && self
                        .turn_items
                        .iter()
                        .any(|old| old.id == item.id && old.ordinal != item.ordinal);
                upsert_by(&mut self.turn_items, item, |item| &item.id);
                if moved {
                    self.turn_items.sort_by_key(|item| item.ordinal);
                }
            }
            DomainEventKind::RuntimeRequestUpdated { request } => {
                upsert_by(&mut self.runtime_requests, request, |item| &item.id);
            }
            DomainEventKind::CheckpointUpdated { checkpoint } => {
                upsert_by(&mut self.checkpoints, checkpoint, |item| &item.id);
            }
            DomainEventKind::GitOperationUpdated { operation } => {
                upsert_by(&mut self.git_operations, operation, |item| &item.id);
            }
            DomainEventKind::ThreadDeleted => *self = Self::default(),
        }
    }
}

fn upsert_by<T: Clone, K: PartialEq>(items: &mut Vec<T>, item: &T, key: impl Fn(&T) -> &K) {
    let known = items.iter_mut().rev();
    match known
        .into_iter()
        .find(|existing| key(existing) == key(item))
    {
        Some(existing) => *existing = item.clone(),
        None => items.push(item.clone()),
    }
}
