mod checkpoint;
mod provider;
#[cfg(test)]
mod tests;
mod thread;
mod turn;

use crate::ids::{CommandId, RunId};
pub use checkpoint::{Checkpoint, CheckpointCapture, CheckpointFile, CheckpointStatus};
use chrono::{DateTime, Utc};
pub use provider::{
    PermissionDecision, ProviderRequestKind, ProviderSession, ProviderSessionStatus,
    ProviderThread, ProviderTurn, RuntimeRequest,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
pub use thread::{
    AgentSession, ContextUsage, ForkOrigin, InteractionMode, ModelSelection, Project, RuntimeMode,
    Thread, ThreadTitleOrigin, ThreadTitleState,
};
pub use turn::{
    AssistantStreamTiming, Attachment, Message, MessageRole, MessageStatus, Run, RunStatus,
    TurnItem, TurnItemKind, TurnItemStatus,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<Thread>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<Run>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turn_items: Vec<TurnItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_requests: Vec<RuntimeRequest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkpoints: Vec<Checkpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub git_operations: Vec<crate::git::GitOperation>,
}

impl ThreadState {
    pub fn active_run(&self) -> Option<&Run> {
        self.runs.iter().find(|run| run.status.is_active())
    }

    pub fn is_inherited(&self, run_id: &RunId) -> bool {
        let run = self.runs.iter().find(|run| run.id == *run_id);
        self.thread
            .as_ref()
            .zip(run)
            .is_some_and(|(thread, run)| thread.inherits(run))
    }

    pub fn own_items(&self) -> impl Iterator<Item = &TurnItem> {
        let inherited = self
            .runs
            .iter()
            .filter(|run| {
                self.thread
                    .as_ref()
                    .is_some_and(|thread| thread.inherits(run))
            })
            .map(|run| &run.id)
            .collect::<HashSet<_>>();
        self.turn_items.iter().filter(move |item| {
            item.run_id
                .as_ref()
                .is_none_or(|run| !inherited.contains(run))
        })
    }

    pub fn next_run_ordinal(&self) -> u32 {
        self.runs.iter().map(|run| run.ordinal).max().unwrap_or(0) + 1
    }

    pub fn next_checkpoint_ordinal(&self) -> u32 {
        self.checkpoints
            .iter()
            .map(|checkpoint| checkpoint.ordinal)
            .max()
            .unwrap_or(0)
            + 1
    }

    pub fn next_item_ordinal(&self) -> u32 {
        self.turn_items
            .iter()
            .map(|item| item.ordinal)
            .max()
            .unwrap_or(0)
            + 1
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandReceipt {
    pub command_id: CommandId,
    pub command_type: String,
    pub status: CommandReceiptStatus,
    pub created_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CommandReceiptStatus {
    Accepted,
    Rejected,
    Failed,
}
