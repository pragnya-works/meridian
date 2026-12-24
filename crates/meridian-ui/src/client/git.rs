use super::endpoints::encode;
use super::protocol::GitRequest;
use meridian_core::ids::{GitOperationId, ThreadId};
use meridian_server::git::DiffScope;
use meridian_server::transport::{
    GitCommitInput, GitDiffInput, GitDraftCommitInput, GitPullRequestInput, GitPushInput,
};
use serde_json::{Value, json};

pub(super) enum GitPending {
    Status,
    Diff(DiffScope),
    CommitDraft,
    PullRequestDraft,
    Requested(GitOperationId),
}

pub(super) fn git_call(
    thread_id: ThreadId,
    request: GitRequest,
) -> Result<(&'static str, Value, GitPending), String> {
    Ok(match request {
        GitRequest::Status => (
            "git.status",
            json!({ "thread_id": thread_id }),
            GitPending::Status,
        ),
        GitRequest::Diff(scope) => (
            "git.diff",
            encode(GitDiffInput { thread_id, scope })?,
            GitPending::Diff(scope),
        ),
        GitRequest::DraftCommit { paths } => (
            "git.draftCommit",
            encode(GitDraftCommitInput { thread_id, paths })?,
            GitPending::CommitDraft,
        ),
        GitRequest::DraftPullRequest => (
            "git.draftPullRequest",
            json!({ "thread_id": thread_id }),
            GitPending::PullRequestDraft,
        ),
        GitRequest::Commit {
            operation_id,
            message,
            paths,
            allow_default_branch,
        } => (
            "git.commit",
            encode(GitCommitInput {
                thread_id,
                operation_id: operation_id.clone(),
                message,
                paths,
                allow_default_branch,
            })?,
            GitPending::Requested(operation_id),
        ),
        GitRequest::Push {
            operation_id,
            allow_default_branch,
        } => (
            "git.push",
            encode(GitPushInput {
                thread_id,
                operation_id: operation_id.clone(),
                allow_default_branch,
            })?,
            GitPending::Requested(operation_id),
        ),
        GitRequest::CreatePullRequest {
            operation_id,
            title,
            body,
            draft,
        } => (
            "git.createPullRequest",
            encode(GitPullRequestInput {
                thread_id,
                operation_id: operation_id.clone(),
                title,
                body,
                draft,
            })?,
            GitPending::Requested(operation_id),
        ),
    })
}
