use super::{DomainEvent, EffectIntent};
use crate::domain::{Checkpoint, Message, Run, RuntimeRequest, TurnItem};
use crate::ids::MessageId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CommandDecision {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<DomainEvent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectIntent>,
    #[serde(default)]
    pub inherited: Inherited,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Inherited {
    pub runs: Vec<Run>,
    pub messages: Vec<InheritedMessage>,
    pub turn_items: Vec<TurnItem>,
    pub runtime_requests: Vec<RuntimeRequest>,
    pub checkpoints: Vec<Checkpoint>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InheritedMessage {
    pub from: MessageId,
    pub message: Message,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommandRejection {
    #[error("thread already exists")]
    ThreadAlreadyExists,
    #[error("thread does not exist")]
    ThreadMissing,
    #[error("thread is archived")]
    ThreadArchived,
    #[error("archive the thread before deleting it")]
    ThreadNotArchived,
    #[error("run does not exist")]
    RunMissing,
    #[error("run is already terminal")]
    RunAlreadyTerminal,
    #[error("run has already started")]
    RunNotQueued,
    #[error("another run is ahead of this run in the thread")]
    RunNotFirst,
    #[error("the requested turn is no longer accepting steering")]
    RunNotSteerable,
    #[error("this follow-up is being delivered to the provider")]
    SteerInFlight,
    #[error("message text is empty")]
    EmptyMessage,
    #[error("the tool call that launched this sub-agent is not part of the turn")]
    ParentItemMissing,
    #[error("runtime request does not exist or is already resolved")]
    RuntimeRequestMissing,
    #[error("the answers do not match the questions")]
    InvalidUserInput,
    #[error("thread title is empty")]
    EmptyTitle,
    #[error("thread has an active run; interrupt it first")]
    ThreadBusy,
    #[error("another git operation is still running on this thread")]
    GitOperationInFlight,
    #[error("git operation does not exist")]
    GitOperationMissing,
    #[error("git operation already finished")]
    GitOperationFinished,
    #[error("commit message is empty")]
    EmptyCommitMessage,
    #[error("pull request title is empty")]
    EmptyPullRequestTitle,
    #[error("the agent is working; try again after the turn finishes")]
    AgentWorking,
    #[error("this sub-agent does not exist")]
    SubAgentMissing,
    #[error("this sub-agent is no longer working")]
    SubAgentNotWorking,
    #[error("another message was already sent under this id")]
    MessageIdTaken,
    #[error("the turn’s file snapshot does not exist")]
    CheckpointMissing,
    #[error("no file changes were recorded for this turn")]
    NothingToRevert,
    #[error("a revert already covers this turn; undo it first")]
    AlreadyReverted,
    #[error("files on this thread are still being reverted")]
    RevertInFlight,
    #[error("this revert is not running")]
    RevertNotRunning,
    #[error("there is no revert to undo")]
    NothingToUndo,
    #[error("wait for the turn to finish before branching from it")]
    TurnUnfinished,
    #[error("this message was sent into a turn that was already running; branch that turn")]
    MessageSteered,
    #[error("this turn happened in the original thread; revert it there")]
    TurnInherited,
    #[error("wait for the rewind to finish")]
    RewindInFlight,
    #[error("there is no rewind to undo")]
    NothingToUndoRewind,
}
