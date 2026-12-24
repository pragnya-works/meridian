//! The runtime's source-control service: reads of a thread's checkout, drafts
//! written by the thread's agent, and the outbox worker that runs commits,
//! pushes and pull requests.

use crate::git::{self, Checkout, DiffScope, GitDiff, GitStatus};
use crate::hosting::{Hosting, PullRequestRequest};
use crate::{
    AcceptedCommand, Runtime, RuntimeError, RuntimeRequest, RuntimeResult, submit_command,
};
use meridian_core::domain::Thread;
use meridian_core::git::{
    DRAFT_OUTPUT_BYTES, DraftInput, GitAction, GitFailure, GitFailureKind, GitOperation,
    GitOperationResult, GitOutcome, PullRequestDraft, clean_commit_message, commit_message_prompt,
    parse_pull_request_draft, pull_request_prompt,
};
use meridian_core::ids::{CommandId, GitOperationId, ThreadId};
use meridian_core::orchestration::{CommandRejection, OrchestrationCommand};
use meridian_core::title::title_context;
use meridian_provider::{IsolatedPrompt, OutputLimit};
use meridian_store::Store;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc};

/// Drafts run a model call; a couple at a time is plenty for one host.
static DRAFT_SLOTS: Semaphore = Semaphore::const_new(2);
const DRAFT_TIMEOUT: Duration = Duration::from_secs(120);

/// The directory a thread's git operations run in, and the branch they must
/// stay on when the thread owns one.
struct ThreadCheckout {
    cwd: PathBuf,
    branch: Option<String>,
}

impl ThreadCheckout {
    fn checkout(&self) -> Checkout<'_> {
        Checkout {
            cwd: &self.cwd,
            branch: self.branch.as_deref(),
        }
    }
}

/// An isolated thread works only in its own worktree, never in the
/// project's checkout. Other threads work in the project's checkout.
async fn thread_checkout(store: &Store, thread: &Thread) -> Result<ThreadCheckout, GitFailure> {
    if let Some(path) = &thread.worktree_path {
        return Ok(ThreadCheckout {
            cwd: PathBuf::from(path),
            branch: thread.branch.clone(),
        });
    }
    if thread.worktree_isolation {
        return Err(GitFailure::new(
            GitFailureKind::Other,
            "This thread’s worktree is created when its first turn starts.",
        ));
    }
    let project = store
        .get_project(thread.project_id.clone())
        .await
        .map_err(|error| GitFailure::new(GitFailureKind::Other, error.to_string()))?
        .ok_or_else(|| {
            GitFailure::new(GitFailureKind::Other, "The thread’s project is missing.")
        })?;
    Ok(ThreadCheckout {
        cwd: PathBuf::from(project.workspace_root),
        branch: None,
    })
}

impl Runtime {
    async fn git_thread(&self, thread_id: ThreadId) -> RuntimeResult<(Thread, ThreadCheckout)> {
        let thread = self
            .store
            .get_thread(thread_id)
            .await?
            .ok_or(CommandRejection::ThreadMissing)?;
        let checkout = thread_checkout(&self.store, &thread)
            .await
            .map_err(RuntimeError::Git)?;
        Ok((thread, checkout))
    }

    pub async fn git_status(&self, thread_id: ThreadId) -> RuntimeResult<GitStatus> {
        let (_, checkout) = self.git_thread(thread_id).await?;
        let mut status = git::status(&checkout.cwd)
            .await
            .map_err(RuntimeError::Git)?;
        status.hosting = status
            .remote
            .as_ref()
            .and_then(|remote| self.workspace_effects.hosting.for_remote(&remote.url))
            .map(|adapter| adapter.info());
        if let (Some(remote), Some(branch), Some(head)) =
            (&status.remote, &status.branch, &status.head)
            && !status.on_default_branch
        {
            status.host_branch = self
                .workspace_effects
                .hosting
                .open_pull_request(&checkout.cwd, &remote.url, branch, head)
                .await
                .map(|open_pull_request| git::HostBranch { open_pull_request });
        }
        Ok(status)
    }

    pub async fn git_diff(&self, thread_id: ThreadId, scope: DiffScope) -> RuntimeResult<GitDiff> {
        let (_, checkout) = self.git_thread(thread_id).await?;
        git::diff(&checkout.cwd, scope)
            .await
            .map_err(RuntimeError::Git)
    }

    /// A commit message for the uncommitted changes, or for `paths` among
    /// them, written by the thread's agent from the diff and conversation.
    pub async fn draft_commit_message(
        &self,
        thread_id: ThreadId,
        paths: Vec<String>,
    ) -> RuntimeResult<String> {
        let (thread, checkout) = self.git_thread(thread_id.clone()).await?;
        let mut diff = git::diff(&checkout.cwd, DiffScope::Uncommitted)
            .await
            .map_err(RuntimeError::Git)?;
        if !paths.is_empty() {
            keep_paths(&mut diff, &paths);
        }
        if diff.files.is_empty() {
            return Err(RuntimeError::Git(GitFailure::new(
                GitFailureKind::NothingToCommit,
                "There are no changes to describe.",
            )));
        }
        let subjects = git::subjects(&checkout.cwd, "HEAD", 10).await;
        let prompt = |conversation: &str| {
            commit_message_prompt(&DraftInput {
                conversation,
                files: &file_summary(&diff),
                diff: &diff.patch,
                recent_subjects: &subjects,
            })
        };
        let reply = self.draft(thread, thread_id, prompt).await?;
        clean_commit_message(&reply).ok_or_else(empty_draft)
    }

    /// A pull request title and description for the branch's commits.
    pub async fn draft_pull_request(&self, thread_id: ThreadId) -> RuntimeResult<PullRequestDraft> {
        let (thread, checkout) = self.git_thread(thread_id.clone()).await?;
        let diff = git::diff(&checkout.cwd, DiffScope::Branch)
            .await
            .map_err(RuntimeError::Git)?;
        let against = diff.against.clone().unwrap_or_default();
        if diff.files.is_empty() {
            return Err(RuntimeError::Git(GitFailure::new(
                GitFailureKind::NothingToCommit,
                format!("This branch has no commits that {against} doesn’t have yet."),
            )));
        }
        let subjects = git::subjects(&checkout.cwd, &format!("{against}..HEAD"), 30).await;
        let prompt = |conversation: &str| {
            pull_request_prompt(&DraftInput {
                conversation,
                files: &file_summary(&diff),
                diff: &diff.patch,
                recent_subjects: &subjects,
            })
        };
        let reply = self.draft(thread, thread_id, prompt).await?;
        parse_pull_request_draft(&reply).ok_or_else(empty_draft)
    }

    async fn draft(
        &self,
        thread: Thread,
        thread_id: ThreadId,
        prompt: impl FnOnce(&str) -> String,
    ) -> RuntimeResult<String> {
        let provider = self
            .providers
            .get(&thread.model_selection.provider_instance_id)?;
        if !provider.descriptor().capabilities.isolated_prompts {
            return Err(RuntimeError::Git(GitFailure::new(
                GitFailureKind::Other,
                "This thread’s agent can’t write drafts. Write the message yourself.",
            )));
        }
        let state = self.store.load_thread(thread_id).await?;
        let prompt = prompt(&title_context(&state));
        let _slot = DRAFT_SLOTS
            .acquire()
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?;
        let request = IsolatedPrompt {
            thread,
            prompt,
            limit: OutputLimit::Bytes(DRAFT_OUTPUT_BYTES),
        };
        match tokio::time::timeout(DRAFT_TIMEOUT, provider.answer_isolated_prompt(request)).await {
            Ok(Ok(Some(reply))) => Ok(reply),
            Ok(Ok(None)) => Err(empty_draft()),
            Ok(Err(error)) => Err(error.into()),
            Err(_) => Err(RuntimeError::Git(GitFailure::new(
                GitFailureKind::TimedOut,
                "The agent didn’t finish the draft within two minutes.",
            ))),
        }
    }

    /// Records a commit, push or pull request for the outbox to run.
    pub async fn request_git_operation(
        &self,
        thread_id: ThreadId,
        operation_id: GitOperationId,
        action: GitAction,
        allow_default_branch: bool,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::GitOperationRequest {
            command_id: CommandId::new(),
            thread_id,
            operation_id,
            action,
            allow_default_branch,
        })
        .await
    }
}

fn empty_draft() -> RuntimeError {
    RuntimeError::Git(GitFailure::new(
        GitFailureKind::Other,
        "The agent returned an empty draft. Try again or write it yourself.",
    ))
}

fn file_summary(diff: &GitDiff) -> String {
    diff.files
        .iter()
        .map(|file| format!("+{} −{} {}", file.added, file.removed, file.path))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Narrows a diff to the files a commit will include.
fn keep_paths(diff: &mut GitDiff, paths: &[String]) {
    let wanted = |path: &str| paths.iter().any(|wanted| wanted == path);
    diff.files
        .retain(|file| wanted(&file.path) || file.previous_path.as_deref().is_some_and(wanted));
    let mut patch = String::with_capacity(diff.patch.len());
    let mut keep = false;
    for line in diff.patch.split_inclusive('\n') {
        if let Some(header) = line.strip_prefix("diff --git ") {
            keep = diff
                .files
                .iter()
                .any(|file| header.trim_end().ends_with(&format!(" b/{}", file.path)));
        }
        if keep {
            patch.push_str(line);
        }
    }
    diff.patch = patch;
}

/// Runs one recorded operation and reports its result as durable state.
/// A worker that restarts finds the operation running and runs it again;
/// each action is safe to repeat.
pub(crate) async fn execute_git_operation(
    thread_id: ThreadId,
    operation_id: GitOperationId,
    store: Store,
    tx: mpsc::Sender<RuntimeRequest>,
    hosting: &Hosting,
) -> RuntimeResult<()> {
    let state = store.load_thread(thread_id.clone()).await?;
    let (Some(thread), Some(operation)) = (
        state.thread,
        state
            .git_operations
            .into_iter()
            .find(|operation| operation.id == operation_id),
    ) else {
        return Ok(());
    };
    if operation.status.is_terminal() {
        return Ok(());
    }
    let result = match thread_checkout(&store, &thread).await {
        Err(failure) => Err(failure),
        Ok(checkout) => {
            let head = git::head_before_write(&checkout.cwd).await;
            let started = submit_command(
                tx.clone(),
                OrchestrationCommand::GitOperationStarted {
                    command_id: CommandId::new(),
                    thread_id: thread_id.clone(),
                    operation_id: operation_id.clone(),
                    head: head.clone(),
                },
            )
            .await;
            match started {
                Err(RuntimeError::CommandRejected(
                    CommandRejection::ThreadMissing
                    | CommandRejection::GitOperationMissing
                    | CommandRejection::GitOperationFinished,
                )) => return Ok(()),
                result => result?,
            }
            let head_before = operation.head_before.clone().or(head);
            run(
                checkout.checkout(),
                &operation,
                head_before.as_deref(),
                hosting,
            )
            .await
        }
    };
    let result = match result {
        Ok(outcome) => GitOperationResult::Succeeded(outcome),
        Err(failure) => GitOperationResult::Failed(failure),
    };
    match submit_command(
        tx,
        OrchestrationCommand::GitOperationSettled {
            command_id: CommandId::new(),
            thread_id,
            operation_id,
            result,
        },
    )
    .await
    {
        Err(RuntimeError::CommandRejected(
            CommandRejection::ThreadMissing | CommandRejection::GitOperationFinished,
        )) => Ok(()),
        result => result,
    }
}

async fn run(
    checkout: Checkout<'_>,
    operation: &GitOperation,
    head_before: Option<&str>,
    hosting: &Hosting,
) -> Result<GitOutcome, GitFailure> {
    match &operation.action {
        GitAction::Commit { message, paths } => {
            git::commit(
                checkout,
                message,
                paths,
                operation.allow_default_branch,
                head_before,
            )
            .await
        }
        GitAction::Push => git::push(checkout, operation.allow_default_branch).await,
        GitAction::CreatePullRequest { title, body, draft } => {
            open_pull_request(checkout, title, body, *draft, hosting).await
        }
    }
}

/// Pushes the branch when the remote is behind, then opens the pull
/// request, or returns the one already open for the branch.
async fn open_pull_request(
    checkout: Checkout<'_>,
    title: &str,
    body: &str,
    draft: bool,
    hosting: &Hosting,
) -> Result<GitOutcome, GitFailure> {
    let cwd = checkout.cwd;
    let branch = git::writable_branch(checkout, true).await?;
    let status = git::status(cwd).await?;
    let base = status.base.ok_or_else(|| {
        GitFailure::new(
            GitFailureKind::Other,
            "Meridian couldn’t find the branch to merge into.",
        )
    })?;
    if base.name == branch {
        return Err(GitFailure::new(
            GitFailureKind::BranchMismatch,
            format!("A pull request needs a branch other than {branch}."),
        ));
    }
    if base.ahead == 0 {
        return Err(GitFailure::new(
            GitFailureKind::NothingToCommit,
            format!(
                "This branch has no commits that {} doesn’t have yet.",
                base.reference
            ),
        ));
    }
    let remote = status.remote.ok_or_else(|| {
        GitFailure::new(
            GitFailureKind::NoRemote,
            "This repository has no remote to open a pull request on.",
        )
    })?;
    let adapter = hosting.for_remote(&remote.url).ok_or_else(|| {
        GitFailure::new(
            GitFailureKind::HostUnsupported,
            format!("Meridian can’t open pull requests on {}.", remote.url),
        )
    })?;
    if !adapter.info().capabilities.pull_requests {
        return Err(GitFailure::new(
            GitFailureKind::HostUnsupported,
            "This host doesn’t support pull requests.",
        ));
    }
    // Always push rather than trusting the remote-tracking ref: it is only
    // as fresh as the last fetch, so a force-push or a deletion on the host
    // would otherwise open a pull request for commits that aren't there.
    // Pushing an up-to-date branch is a no-op that needs no write access.
    let mut outcome = git::push(checkout, true).await?;
    let head = outcome.commit.clone().or(status.head).unwrap_or_default();
    if let Some(existing) = adapter.find_pull_request(cwd, &remote.url, &branch).await? {
        hosting.remember_pull_request(&remote.url, &branch, &head, existing.clone());
        outcome.pull_request = Some(existing);
        return Ok(outcome);
    }
    let created = adapter
        .create_pull_request(
            cwd,
            &remote.url,
            &PullRequestRequest {
                head: &branch,
                base: &base.name,
                title,
                body,
                draft: draft && adapter.info().capabilities.draft_pull_requests,
            },
        )
        .await?;
    hosting.remember_pull_request(&remote.url, &branch, &head, created.clone());
    outcome.pull_request = Some(created);
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{DiffFile, FileChange};

    #[test]
    fn a_commit_draft_sees_only_the_selected_files() {
        let file = |path: &str, previous: Option<&str>| DiffFile {
            path: path.to_owned(),
            previous_path: previous.map(str::to_owned),
            change: FileChange::Modified,
            added: 1,
            removed: 0,
            binary: false,
        };
        let mut diff = GitDiff {
            scope: DiffScope::Uncommitted,
            against: Some("HEAD".to_owned()),
            files: vec![
                file("a.rs", None),
                file("b.rs", None),
                file("new.rs", Some("old.rs")),
            ],
            patch: "diff --git a/a.rs b/a.rs\n+a\ndiff --git a/b.rs b/b.rs\n+b\n\
                    diff --git a/old.rs b/new.rs\n+n\n"
                .to_owned(),
            truncated: false,
            commits: None,
        };
        keep_paths(&mut diff, &["b.rs".to_owned(), "old.rs".to_owned()]);
        assert_eq!(
            diff.files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>(),
            ["b.rs", "new.rs"]
        );
        assert_eq!(
            diff.patch,
            "diff --git a/b.rs b/b.rs\n+b\ndiff --git a/old.rs b/new.rs\n+n\n"
        );
    }
}
