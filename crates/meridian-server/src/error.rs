use super::terminal;
use meridian_core::orchestration::CommandRejection;
use meridian_store::StoreError;

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    CommandRejected(#[from] CommandRejection),
    #[error("runtime worker stopped")]
    WorkerStopped,
    #[error("project is missing for thread")]
    ProjectMissing,
    #[error("project does not exist")]
    ProjectNotFound,
    #[error("“{title}” keeps the project from being deleted: {reason}")]
    ProjectThreadBlocked {
        title: String,
        reason: CommandRejection,
    },
    #[error("run is missing from projection")]
    RunMissing,
    #[error("message is missing from projection")]
    MessageMissing,
    #[error("worktree error: {0}")]
    Worktree(String),
    #[error("provider error: {0}")]
    Provider(#[from] meridian_provider::ProviderError),
    #[error("{0}")]
    CustomModel(String),
    #[error("{0}")]
    Agent(String),
    #[error("{0}")]
    Attachment(String),
    #[error("{0}")]
    WorkspaceFile(String),
    #[error("{}", .0.message)]
    Git(meridian_core::git::GitFailure),
    #[error("{0}")]
    Revert(String),
    #[error("{0}")]
    Snapshots(String),
    #[error("{0}")]
    Terminal(terminal::TerminalError),
}

pub type RuntimeResult<T> = Result<T, RuntimeError>;
