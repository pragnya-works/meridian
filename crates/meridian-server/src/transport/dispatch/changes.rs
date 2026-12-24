use crate::Runtime;
use crate::transport::dispatch::{answer, reply};
use crate::transport::requests::{
    CheckpointInput, GitCommitInput, GitDiffInput, GitDraftCommitInput, GitPullRequestInput,
    GitPushInput, RevertInput, ThreadGetInput, decode,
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
            reply(decode(params), |input: ThreadGetInput| {
                runtime.git_status(input.thread_id)
            })
            .await
        }
        "git.diff" => {
            reply(decode(params), |input: GitDiffInput| {
                runtime.git_diff(input.thread_id, input.scope)
            })
            .await
        }
        "git.draftCommit" => {
            reply(decode(params), |input: GitDraftCommitInput| {
                runtime.draft_commit_message(input.thread_id, input.paths)
            })
            .await
        }
        "git.draftPullRequest" => {
            reply(decode(params), |input: ThreadGetInput| {
                runtime.draft_pull_request(input.thread_id)
            })
            .await
        }
        "git.commit" => {
            let input: GitCommitInput = decode(params)?;
            let action = GitAction::Commit {
                message: input.message,
                paths: input.paths,
            };
            answer(runtime.request_git_operation(
                input.thread_id,
                input.operation_id,
                action,
                input.allow_default_branch,
            ))
            .await
        }
        "git.push" => {
            reply(decode(params), |input: GitPushInput| {
                runtime.request_git_operation(
                    input.thread_id,
                    input.operation_id,
                    GitAction::Push,
                    input.allow_default_branch,
                )
            })
            .await
        }
        "git.createPullRequest" => {
            let input: GitPullRequestInput = decode(params)?;
            let action = GitAction::CreatePullRequest {
                title: input.title,
                body: input.body,
                draft: input.draft,
            };
            answer(runtime.request_git_operation(
                input.thread_id,
                input.operation_id,
                action,
                false,
            ))
            .await
        }
        "checkpoint.preview-revert" => {
            reply(decode(params), |input: CheckpointInput| {
                runtime.preview_revert(input.thread_id, input.checkpoint_id)
            })
            .await
        }
        "checkpoint.revert" => {
            reply(decode(params), |input: RevertInput| {
                runtime.revert_files(input.thread_id, input.checkpoint_id, input.plan)
            })
            .await
        }
        "checkpoint.undo-revert" => {
            reply(decode(params), |input: CheckpointInput| {
                runtime.undo_revert(input.thread_id, input.checkpoint_id)
            })
            .await
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
