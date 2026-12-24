pub mod acp;
pub mod agents;
mod approvals;
pub mod catalog;
pub mod codex;
mod continuity;
mod driver;
mod event;
mod inbox;
mod permission;
mod registry;
mod replay;
mod request;
mod slots;
#[cfg(test)]
mod tests;
mod user_input;

pub use driver::{
    ModelOption, ProviderCapabilities, ProviderChanges, ProviderDescriptor, ProviderDriver,
    ReasoningEffortOption, SteerDelivery, SubAgentMessage,
};
pub use event::ProviderEvent;
pub use permission::{AutoPermissionHandler, PermissionHandler, PermissionRequest};
pub use registry::{ProviderRegistry, TurnLease};
pub use replay::ReplayProvider;
pub(crate) use request::prompt_text;
pub use request::{IsolatedPrompt, OutputLimit, ProviderAttachment, ProviderTurnRequest};
use std::fmt::Debug;

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("provider `{0}` is not registered")]
    NotRegistered(String),
    #[error("provider runtime error: {0}")]
    Runtime(String),
    #[error("{0}")]
    Workspace(String),
    #[error("{0}")]
    Unconfirmed(String),
    #[error("provider event consumer stopped")]
    EventConsumerStopped,
}
