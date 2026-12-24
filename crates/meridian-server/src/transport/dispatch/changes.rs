use super::to_value;
use crate::Runtime;
use crate::transport::requests::{
    CheckpointInput, GitCommitInput, GitDiffInput, GitDraftCommitInput, GitPullRequestInput,
    GitPushInput, RevertInput, ThreadGetInput,
};
use crate::transport::wire::WireError;
use meridian_core::git::GitAction;
use serde_json::Value;

pub(super) async fn dispatch_changes(
    runtime: &Runtime,
    method: &str,
    params: Value,
) -> Result<Value, WireError> {
    match method {
        "git.status" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .git_status(input.thread_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.diff" => {
            let input: GitDiffInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .git_diff(input.thread_id, input.scope)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.draftCommit" => {
            let input: GitDraftCommitInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .draft_commit_message(input.thread_id, input.paths)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.draftPullRequest" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .draft_pull_request(input.thread_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.commit" => {
            let input: GitCommitInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let action = GitAction::Commit {
                message: input.message,
                paths: input.paths,
            };
            to_value(
                runtime
                    .request_git_operation(
                        input.thread_id,
                        input.operation_id,
                        action,
                        input.allow_default_branch,
                    )
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.push" => {
            let input: GitPushInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .request_git_operation(
                        input.thread_id,
                        input.operation_id,
                        GitAction::Push,
                        input.allow_default_branch,
                    )
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.createPullRequest" => {
            let input: GitPullRequestInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let action = GitAction::CreatePullRequest {
                title: input.title,
                body: input.body,
                draft: input.draft,
            };
            to_value(
                runtime
                    .request_git_operation(input.thread_id, input.operation_id, action, false)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "checkpoint.preview-revert" => {
            let input: CheckpointInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .preview_revert(input.thread_id, input.checkpoint_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "checkpoint.revert" => {
            let input: RevertInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .revert_files(input.thread_id, input.checkpoint_id, input.plan)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "checkpoint.undo-revert" => {
            let input: CheckpointInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .undo_revert(input.thread_id, input.checkpoint_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
