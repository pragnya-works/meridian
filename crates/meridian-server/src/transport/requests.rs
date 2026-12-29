use super::wire::WireError;
use crate::attachments::AttachmentUpload;
use crate::git::DiffScope;
use crate::input::DispatchMessageInput;
use meridian_core::domain::PermissionDecision;
use meridian_core::ids::{
    CheckpointId, CommandId, GitOperationId, ProjectId, RunId, RuntimeRequestId, ThreadId,
    TurnItemId,
};
use meridian_core::orchestration::{ForkPoint, RewindFiles};
use meridian_core::user_input::Answers;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadGetInput {
    pub thread_id: ThreadId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadForkInput {
    pub thread_id: ThreadId,
    pub fork_id: ThreadId,
    pub point: ForkPoint,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadUndoRewindInput {
    pub thread_id: ThreadId,
    pub rewind_id: CommandId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRewindInput {
    pub thread_id: ThreadId,
    pub run_id: RunId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<RewindFiles>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSearchInput {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDeleteInput {
    pub project_id: ProjectId,
}

#[derive(Deserialize)]
pub(super) struct WorkspaceBranchInput {
    pub(super) project_id: ProjectId,
    pub(super) thread_id: Option<ThreadId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDiffInput {
    pub thread_id: ThreadId,
    pub scope: DiffScope,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDraftCommitInput {
    pub thread_id: ThreadId,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCommitInput {
    pub thread_id: ThreadId,
    pub operation_id: GitOperationId,
    pub message: String,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub allow_default_branch: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitPushInput {
    pub thread_id: ThreadId,
    pub operation_id: GitOperationId,
    #[serde(default)]
    pub allow_default_branch: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitPullRequestInput {
    pub thread_id: ThreadId,
    pub operation_id: GitOperationId,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub draft: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointInput {
    pub thread_id: ThreadId,
    pub checkpoint_id: CheckpointId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevertInput {
    pub thread_id: ThreadId,
    pub checkpoint_id: CheckpointId,
    pub plan: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubAgentInput {
    pub thread_id: ThreadId,
    pub item_id: TurnItemId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubAgentMessageInput {
    pub thread_id: ThreadId,
    pub item_id: TurnItemId,
    pub message_id: TurnItemId,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunInterruptInput {
    pub thread_id: ThreadId,
    pub run_id: RunId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SteerMessageInput {
    #[serde(flatten)]
    pub message: DispatchMessageInput,
    pub target_run_id: RunId,
}

#[derive(Serialize, Deserialize)]
pub struct WithAttachments<T> {
    #[serde(flatten)]
    pub input: T,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentUpload>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteerQueuedRunInput {
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub target_run_id: RunId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditQueuedRunInput {
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionResolveInput {
    pub thread_id: ThreadId,
    pub request_id: RuntimeRequestId,
    pub decision: PermissionDecision,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum UserInputResponse {
    Answer { answers: Answers },
    Skip,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserInputResolveInput {
    pub thread_id: ThreadId,
    pub request_id: RuntimeRequestId,
    #[serde(flatten)]
    pub response: UserInputResponse,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsAfterInput {
    pub after_sequence: i64,
    #[serde(default = "default_event_limit")]
    pub limit: usize,
}

fn default_event_limit() -> usize {
    500
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelsInput {
    pub provider_instance_id: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

fn decode_as<T: DeserializeOwned>(params: Value, message: &str) -> Result<T, WireError> {
    serde_json::from_value(params).map_err(|_| WireError {
        code: -32602,
        message: message.into(),
    })
}

pub(super) fn decode<T: DeserializeOwned>(params: Value) -> Result<T, WireError> {
    serde_json::from_value(params).map_err(WireError::invalid_params)
}

pub(super) fn decode_submission<T: DeserializeOwned>(
    params: Value,
) -> Result<WithAttachments<T>, WireError> {
    decode_as(params, "Invalid message or attachment parameters.")
}

pub(super) fn decode_custom_model<T: DeserializeOwned>(params: Value) -> Result<T, WireError> {
    decode_as(params, "Invalid custom-model settings.")
}

pub(super) fn decode_agent<T: DeserializeOwned>(params: Value) -> Result<T, WireError> {
    decode_as(params, "Invalid agent settings.")
}

pub(super) fn decode_answer(params: Value) -> Result<UserInputResolveInput, WireError> {
    decode_as(params, "Invalid question response.")
}
