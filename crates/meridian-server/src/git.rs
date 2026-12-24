mod command;
mod diff;
mod failures;
mod status;
#[cfg(test)]
mod tests;

pub(crate) use command::SCRUBBED_ENV;
use command::{Options, git, git_with, read};
pub use diff::{DiffFile, DiffScope, FileChange, GitDiff, diff};
use failures::{classify_commit_failure, classify_push_failure, same_message};
use meridian_core::git::{GitFailure, GitFailureKind, GitOutcome};
use status::default_branch;
pub use status::{BaseBranch, Checkout, GitRemote, GitStatus, HostBranch, status};
use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

const READ_TIMEOUT: Duration = Duration::from_secs(30);
const COMMIT_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PUSH_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub const MAX_PATCH_BYTES: usize = 2 * 1024 * 1024;
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
pub const UNBORN_HEAD: &str = EMPTY_TREE;

pub async fn subjects(cwd: &Path, range: &str, count: usize) -> Vec<String> {
    read(cwd, &["log", &format!("-{count}"), "--format=%s", range])
        .await
        .map(|log| log.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

pub async fn head(cwd: &Path) -> Option<String> {
    rev(cwd, "HEAD").await
}

pub async fn head_before_write(cwd: &Path) -> Option<String> {
    if let Some(head) = head(cwd).await {
        return Some(head);
    }
    read(cwd, &["symbolic-ref", "--quiet", "HEAD"])
        .await
        .map(|_| UNBORN_HEAD.to_owned())
}

pub async fn commit(
    checkout: Checkout<'_>,
    message: &str,
    paths: &[String],
    allow_default_branch: bool,
    head_before: Option<&str>,
) -> Result<GitOutcome, GitFailure> {
    let branch = writable_branch(checkout, allow_default_branch).await?;
    let cwd = checkout.cwd;
    let current = rev(cwd, "HEAD").await;
    if let (Some(before), Some(current)) = (head_before, current.as_deref())
        && before != current
        && read(cwd, &["log", "-1", "--format=%B", current])
            .await
            .is_some_and(|committed| same_message(&committed, message))
    {
        return Ok(GitOutcome {
            commit: Some(current.to_owned()),
            branch: Some(branch),
            ..GitOutcome::default()
        });
    }

    let literal = [("GIT_LITERAL_PATHSPECS", OsStr::new("1"))];
    let mut list = vec!["ls-files", "-z", "--"];
    list.extend(paths.iter().map(String::as_str));
    let indexed: std::collections::HashSet<String> = if paths.is_empty() {
        std::collections::HashSet::new()
    } else {
        git_with(cwd, &list, Options::read().env(&literal))
            .await?
            .success()?
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let stageable: Vec<&str> = paths
        .iter()
        .map(String::as_str)
        .filter(|path| indexed.contains(*path) || cwd.join(path).symlink_metadata().is_ok())
        .collect();
    if paths.is_empty() {
        git_with(
            cwd,
            &["add", "-A", "--", "."],
            Options::read().env(&literal),
        )
        .await?
        .success()
        .map_err(|failure| GitFailure::new(GitFailureKind::Other, failure.message))?;
    } else if !stageable.is_empty() {
        let mut add = vec!["add", "-A", "--"];
        add.extend(stageable);
        git_with(cwd, &add, Options::read().env(&literal))
            .await?
            .success()
            .map_err(|failure| GitFailure::new(GitFailureKind::Other, failure.message))?;
    }

    let scope: Vec<&str> = if paths.is_empty() {
        vec!["."]
    } else {
        paths.iter().map(String::as_str).collect()
    };
    let mut staged = vec!["diff", "--cached", "--quiet", "--"];
    staged.extend(&scope);
    let nothing_staged = git_with(cwd, &staged, Options::read().env(&literal))
        .await?
        .status
        == Some(0);
    if nothing_staged {
        return Err(GitFailure::new(
            GitFailureKind::NothingToCommit,
            "There are no changes to commit.",
        ));
    }

    let mut args = vec!["commit", "--file=-"];
    let at_top = paths.is_empty()
        && read(cwd, &["rev-parse", "--show-prefix"])
            .await
            .is_some_and(|prefix| prefix.is_empty());
    if !at_top {
        args.extend(["--only", "--"]);
        args.extend(&scope);
    }
    let output = git_with(
        cwd,
        &args,
        Options {
            timeout: COMMIT_TIMEOUT,
            stdin: Some(message.as_bytes()),
            env: &literal,
        },
    )
    .await?;
    if output.status != Some(0) {
        return Err(classify_commit_failure(&output.detail()));
    }
    Ok(GitOutcome {
        commit: rev(cwd, "HEAD").await,
        branch: Some(branch),
        ..GitOutcome::default()
    })
}

pub async fn push(
    checkout: Checkout<'_>,
    allow_default_branch: bool,
) -> Result<GitOutcome, GitFailure> {
    let branch = writable_branch(checkout, allow_default_branch).await?;
    let cwd = checkout.cwd;
    if rev(cwd, "HEAD").await.is_none() {
        return Err(GitFailure::new(
            GitFailureKind::NothingToCommit,
            "This branch has no commits to push yet.",
        ));
    }
    let remote = push_remote(cwd, &branch).await.ok_or_else(|| {
        GitFailure::new(
            GitFailureKind::NoRemote,
            "This repository has no remote to push to. Add one with `git remote add`.",
        )
    })?;
    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
    let ssh = batch_ssh(cwd).await;
    let env: Vec<(&str, &OsStr)> = ssh
        .as_deref()
        .map(|command| ("GIT_SSH_COMMAND", OsStr::new(command)))
        .into_iter()
        .collect();
    let output = git_with(
        cwd,
        &["push", "--porcelain", "--set-upstream", &remote, &refspec],
        Options {
            timeout: PUSH_TIMEOUT,
            stdin: None,
            env: &env,
        },
    )
    .await?;
    if output.status != Some(0) {
        return Err(classify_push_failure(&output.detail()));
    }
    Ok(GitOutcome {
        commit: rev(cwd, "HEAD").await,
        branch: Some(branch),
        remote: Some(remote),
        pull_request: None,
    })
}

pub async fn writable_branch(
    checkout: Checkout<'_>,
    allow_default_branch: bool,
) -> Result<String, GitFailure> {
    let cwd = checkout.cwd;
    let toplevel = git(cwd, &["rev-parse", "--show-toplevel"]).await?;
    if toplevel.status != Some(0) {
        return Err(GitFailure::new(
            GitFailureKind::NotARepository,
            "This folder isn’t inside a Git repository.",
        ));
    }
    let current = read(cwd, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await;
    let Some(current) = current else {
        return Err(GitFailure::new(
            GitFailureKind::BranchMismatch,
            "HEAD is detached. Check out a branch first.",
        ));
    };
    if let Some(expected) = checkout.branch
        && expected != current
    {
        return Err(GitFailure::new(
            GitFailureKind::BranchMismatch,
            format!("The thread’s checkout is on {current}, not its branch {expected}."),
        ));
    }
    if !allow_default_branch {
        let remote = push_remote(cwd, &current).await;
        if default_branch(cwd, remote.as_deref())
            .await
            .is_some_and(|(name, _)| name == current)
        {
            return Err(GitFailure::new(
                GitFailureKind::ProtectedBranch,
                format!("{current} is the repository’s default branch. Confirm to write to it."),
            ));
        }
    }
    Ok(current)
}

pub async fn push_remote(cwd: &Path, branch: &str) -> Option<String> {
    for key in [
        format!("branch.{branch}.pushRemote"),
        "remote.pushDefault".to_owned(),
        format!("branch.{branch}.remote"),
    ] {
        if let Some(remote) = read(cwd, &["config", "--get", &key]).await
            && remote != "."
        {
            return Some(remote);
        }
    }
    single_remote(cwd).await
}

async fn single_remote(cwd: &Path) -> Option<String> {
    let remotes = read(cwd, &["remote"]).await?;
    let remotes = remotes.lines().collect::<Vec<_>>();
    if remotes.contains(&"origin") {
        return Some("origin".to_owned());
    }
    match remotes.as_slice() {
        [only] => Some((*only).to_owned()),
        _ => None,
    }
}

async fn batch_ssh(cwd: &Path) -> Option<String> {
    if std::env::var_os("GIT_SSH_COMMAND").is_some()
        || std::env::var_os("GIT_SSH").is_some()
        || read(cwd, &["config", "--get", "core.sshCommand"])
            .await
            .is_some()
    {
        return None;
    }
    Some("ssh -o BatchMode=yes".to_owned())
}

async fn rev(cwd: &Path, reference: &str) -> Option<String> {
    read(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{reference}^{{commit}}"),
        ],
    )
    .await
}
