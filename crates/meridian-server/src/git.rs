//! Source control on a thread's checkout through the system `git`: status,
//! diffs against HEAD and the base branch, commit and push.
//!
//! Reads never touch the repository's index: uncommitted changes are staged
//! into a scratch copy of it. Writes only run on the user's request, only on
//! the checkout's current branch, and never force anything.

use meridian_core::git::{GitFailure, GitFailureKind, GitOutcome};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Commit hooks can run a project's checks.
const COMMIT_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Push talks to the network and can run pre-push hooks.
const PUSH_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// A patch larger than this is cut at a file boundary. The file list stays
/// complete so the reviewer still sees every changed path.
pub const MAX_PATCH_BYTES: usize = 2 * 1024 * 1024;
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// What an operation records as its starting HEAD on a branch with no
/// commits yet. It is the empty tree's hash, so it can never be a commit
/// at HEAD; it is only ever compared, never given to Git as a revision.
pub const UNBORN_HEAD: &str = EMPTY_TREE;

/// Where an operation runs, and the branch it must stay on.
#[derive(Clone, Copy, Debug)]
pub struct Checkout<'a> {
    pub cwd: &'a Path,
    /// The branch the thread owns. A thread working in the project's own
    /// checkout has none and uses whatever branch is checked out.
    pub branch: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    /// The checked-out branch; None when HEAD is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// The remote branch this one tracks, such as `origin/feature`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// Commits not yet on the upstream, and upstream commits not yet here.
    pub ahead: u32,
    pub behind: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<BaseBranch>,
    /// Whether the checked-out branch is the repository's default branch.
    pub on_default_branch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<GitRemote>,
    /// Files with uncommitted changes, untracked files included.
    pub changed_files: u32,
    pub conflicted_files: u32,
    /// A merge, rebase or similar operation Git is in the middle of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_progress: Option<String>,
    /// What the remote's host lets Meridian do, when an adapter knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosting: Option<crate::hosting::HostingInfo>,
    /// What the host says about this branch's pull request. `None` when it
    /// wasn't asked or couldn't answer, so a client falls back to the pull
    /// requests it recorded itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_branch: Option<HostBranch>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBranch {
    /// The pull request open for the branch, opened in Meridian or anywhere
    /// else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_pull_request: Option<meridian_core::git::PullRequestRef>,
}

/// The branch a pull request would merge into.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseBranch {
    /// The branch name, such as `main`.
    pub name: String,
    /// What the comparison uses, such as `origin/main`.
    pub reference: String,
    /// Commits on this branch that the base does not have, and the reverse.
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRemote {
    pub name: String,
    /// The fetch URL with any embedded credentials removed.
    pub url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiffScope {
    /// Everything not committed yet, untracked files included.
    Uncommitted,
    /// The commits on this branch since it left the base branch: what a
    /// pull request reviewer sees.
    Branch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_path: Option<String>,
    pub change: FileChange,
    pub added: u32,
    pub removed: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDiff {
    pub scope: DiffScope,
    /// What the diff compares against: `HEAD` or the base branch reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub against: Option<String>,
    pub files: Vec<DiffFile>,
    pub patch: String,
    /// The patch was cut at [`MAX_PATCH_BYTES`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// For a branch diff, the commits it spans, counted with the diff so
    /// the two always describe the same moment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits: Option<u32>,
}

/// The checkout's state. File counts cover only `cwd` and below: a project
/// rooted in a folder of a larger repository sees its own files, the same
/// set its diffs list and its commits take.
pub async fn status(cwd: &Path) -> Result<GitStatus, GitFailure> {
    let output = git(
        cwd,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ],
    )
    .await?;
    if output.status != Some(0) && output.stderr.contains("not a git repository") {
        return Err(GitFailure::new(
            GitFailureKind::NotARepository,
            "This folder isn’t inside a Git repository.",
        ));
    }
    let mut status = parse_status(&output.success()?);
    let remote = match status.branch.as_deref() {
        Some(branch) => push_remote(cwd, branch).await,
        None => single_remote(cwd).await,
    };
    if let Some(name) = remote {
        let url = read(cwd, &["remote", "get-url", &name])
            .await
            .unwrap_or_default();
        status.remote = Some(GitRemote {
            name,
            url: strip_credentials(&url),
        });
    }
    let remote_name = status.remote.as_ref().map(|remote| remote.name.as_str());
    if let Some((name, reference)) = default_branch(cwd, remote_name).await {
        status.on_default_branch = status.branch.as_deref() == Some(name.as_str());
        let (behind, ahead) = if status.head.is_some() {
            read(
                cwd,
                &[
                    "rev-list",
                    "--left-right",
                    "--count",
                    &format!("{reference}...HEAD"),
                ],
            )
            .await
            .and_then(|counts| parse_counts(&counts))
            .unwrap_or((0, 0))
        } else {
            (0, 0)
        };
        status.base = Some(BaseBranch {
            name,
            reference,
            ahead,
            behind,
        });
    }
    status.in_progress = in_progress(cwd).await;
    Ok(status)
}

pub async fn diff(cwd: &Path, scope: DiffScope) -> Result<GitDiff, GitFailure> {
    match scope {
        DiffScope::Uncommitted => {
            let head = rev(cwd, "HEAD").await;
            let against = head.clone().unwrap_or_else(|| EMPTY_TREE.to_owned());
            let index = ScratchIndex::stage_all(cwd).await?;
            let env = [("GIT_INDEX_FILE", index.path().as_os_str())];
            let (files, patch, truncated) =
                collect_diff(cwd, &["--cached", &against], &env).await?;
            Ok(GitDiff {
                scope,
                against: head.map(|_| "HEAD".to_owned()),
                files,
                patch,
                truncated,
                commits: None,
            })
        }
        DiffScope::Branch => {
            let status = status(cwd).await?;
            let Some(base) = status.base else {
                return Err(GitFailure::new(
                    GitFailureKind::Other,
                    "Meridian couldn’t find a base branch to compare against.",
                ));
            };
            let merge_base = read(cwd, &["merge-base", &base.reference, "HEAD"])
                .await
                .ok_or_else(|| {
                    GitFailure::new(
                        GitFailureKind::Other,
                        format!("This branch shares no history with {}.", base.reference),
                    )
                })?;
            let (files, patch, truncated) = collect_diff(cwd, &[&merge_base, "HEAD"], &[]).await?;
            Ok(GitDiff {
                scope,
                against: Some(base.reference),
                files,
                patch,
                truncated,
                commits: Some(base.ahead),
            })
        }
    }
}

/// Subjects of the newest commits in `range`, newest first, such as `HEAD`
/// for the repository's style or `origin/main..HEAD` for a branch's commits.
pub async fn subjects(cwd: &Path, range: &str, count: usize) -> Vec<String> {
    read(cwd, &["log", &format!("-{count}"), "--format=%s", range])
        .await
        .map(|log| log.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

pub async fn head(cwd: &Path) -> Option<String> {
    rev(cwd, "HEAD").await
}

/// HEAD before a write, for [`commit`] to recognize its own earlier
/// attempt: the commit, or [`UNBORN_HEAD`] when the branch has none yet.
/// None only when HEAD can't be read at all.
pub async fn head_before_write(cwd: &Path) -> Option<String> {
    if let Some(head) = head(cwd).await {
        return Some(head);
    }
    read(cwd, &["symbolic-ref", "--quiet", "HEAD"])
        .await
        .map(|_| UNBORN_HEAD.to_owned())
}

/// Stages and commits. An empty `paths` list commits every change.
/// `head_before` is HEAD when this operation first started, from
/// [`head_before_write`]: if HEAD has moved since and carries this message,
/// an earlier attempt already committed and that commit is the result. A
/// commit-msg hook that rewrites the message defeats the match, and the
/// repeat then finds nothing left to commit.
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
    // Stage the worktree state of the chosen paths. A path matching neither
    // the index nor the worktree — the source of a rename that is already
    // staged — has nothing to stage, and `git add` would refuse the whole
    // list for it. `git commit --only` still takes it below, where the
    // staged deletion completes the rename.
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

    // Paths are relative to `cwd`, and committing everything means
    // everything in `cwd`'s folder: what the uncommitted diff lists.
    // Changes staged outside a project's folder stay staged.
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
    // At the repository's top the whole index is in scope, and a plain
    // commit can still conclude a merge, which a partial one cannot.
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

/// Pushes the checkout's branch to its remote branch of the same name and
/// records it as the upstream. Pushing an up-to-date branch succeeds.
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

/// The branch a write may use: the thread's own branch, never a detached
/// HEAD, and the default branch only with the user's confirmation.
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

/// The remote a branch pushes to: its configured push remote, the
/// repository's push default, the remote it tracks, `origin`, or the only
/// remote there is.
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

/// The repository's default branch and the reference to compare against:
/// the remote's HEAD, else a conventional name that exists.
async fn default_branch(cwd: &Path, remote: Option<&str>) -> Option<(String, String)> {
    if let Some(remote) = remote
        && let Some(target) = read(
            cwd,
            &[
                "symbolic-ref",
                "--quiet",
                &format!("refs/remotes/{remote}/HEAD"),
            ],
        )
        .await
        && let Some(name) = target.strip_prefix(&format!("refs/remotes/{remote}/"))
    {
        return Some((name.to_owned(), format!("{remote}/{name}")));
    }
    let configured = read(cwd, &["config", "--get", "init.defaultBranch"]).await;
    let candidates = configured
        .into_iter()
        .chain(["main", "master", "trunk"].map(str::to_owned));
    for name in candidates {
        if let Some(remote) = remote
            && rev(cwd, &format!("refs/remotes/{remote}/{name}"))
                .await
                .is_some()
        {
            return Some((name.clone(), format!("{remote}/{name}")));
        }
        if rev(cwd, &format!("refs/heads/{name}")).await.is_some() {
            return Some((name.clone(), name));
        }
    }
    None
}

async fn in_progress(cwd: &Path) -> Option<String> {
    for (marker, label) in [
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
    ] {
        let path = read(
            cwd,
            &["rev-parse", "--path-format=absolute", "--git-path", marker],
        )
        .await?;
        if Path::new(&path).exists() {
            return Some(label.to_owned());
        }
    }
    None
}

/// Makes ssh fail instead of waiting for a passphrase nobody can type,
/// unless the user configured their own ssh command.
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

/// A copy of the repository's index that `git add -A` can fill without
/// changing what the user staged.
struct ScratchIndex {
    file: tempfile::TempPath,
}

impl ScratchIndex {
    async fn stage_all(cwd: &Path) -> Result<Self, GitFailure> {
        let index = read(
            cwd,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )
        .await
        .ok_or_else(|| {
            GitFailure::new(
                GitFailureKind::NotARepository,
                "This folder isn’t inside a Git repository.",
            )
        })?;
        let file = tempfile::Builder::new()
            .prefix("meridian-index-")
            .tempfile()
            .map_err(|error| GitFailure::new(GitFailureKind::Other, error.to_string()))?
            .into_temp_path();
        match tokio::fs::copy(&index, &file).await {
            Ok(_) => {}
            // A repository without commits or staged files has no index yet.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let _ = tokio::fs::remove_file(&file).await;
            }
            Err(error) => return Err(GitFailure::new(GitFailureKind::Other, error.to_string())),
        }
        let scratch = Self { file };
        let env = [("GIT_INDEX_FILE", scratch.path().as_os_str())];
        git_with(cwd, &["add", "-A", "--", "."], Options::read().env(&env))
            .await?
            .success()?;
        Ok(scratch)
    }

    fn path(&self) -> &Path {
        &self.file
    }
}

/// The files, the patch and whether the patch was cut, for `git diff <args>`.
async fn collect_diff(
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &OsStr)],
) -> Result<(Vec<DiffFile>, String, bool), GitFailure> {
    let run = |extra: &[&str]| {
        // `--relative` keeps a project rooted below the repository's top to
        // its own folder and names files from there, the way every other
        // path Meridian exchanges is named. At the top it changes nothing.
        let mut full = vec!["diff", "--no-color", "--no-ext-diff", "-M", "--relative"];
        full.extend_from_slice(extra);
        full.extend_from_slice(args);
        full.push("--");
        full.into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    let numstat = run(&["--numstat", "-z"]);
    let names = run(&["--name-status", "-z"]);
    let patch = run(&[]);
    let numstat = git_with(cwd, &refs(&numstat), Options::read().env(env))
        .await?
        .success()?;
    let names = git_with(cwd, &refs(&names), Options::read().env(env))
        .await?
        .success()?;
    let files = parse_diff_files(&names, &numstat);
    let patch = git_with(cwd, &refs(&patch), Options::read().env(env))
        .await?
        .success()?;
    let (patch, truncated) = clip_patch(patch, MAX_PATCH_BYTES);
    Ok((files, patch, truncated))
}

fn refs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// Cuts a patch to at most `limit` bytes, between files where it can.
pub(crate) fn clip_patch(patch: String, limit: usize) -> (String, bool) {
    if patch.len() <= limit {
        return (patch, false);
    }
    let cut = patch.floor_char_boundary(limit);
    let end = patch[..cut]
        .rfind("\ndiff --git ")
        // One file alone is over the limit: end on a whole line of it.
        .or_else(|| patch[..cut].rfind('\n'))
        .map_or(cut, |end| end + 1);
    (patch[..end].to_owned(), true)
}

fn parse_diff_files(names: &str, numstat: &str) -> Vec<DiffFile> {
    let mut files = Vec::new();
    let mut fields = names.split('\0').filter(|field| !field.is_empty());
    while let Some(code) = fields.next() {
        let change = match code.as_bytes().first() {
            Some(b'A') => FileChange::Added,
            Some(b'D') => FileChange::Deleted,
            Some(b'R') => FileChange::Renamed,
            Some(b'C') => FileChange::Copied,
            Some(b'T') => FileChange::TypeChanged,
            _ => FileChange::Modified,
        };
        let (previous_path, path) = if matches!(change, FileChange::Renamed | FileChange::Copied) {
            let old = fields.next().unwrap_or_default();
            (Some(old.to_owned()), fields.next().unwrap_or_default())
        } else {
            (None, fields.next().unwrap_or_default())
        };
        files.push(DiffFile {
            path: path.to_owned(),
            previous_path,
            change,
            added: 0,
            removed: 0,
            binary: false,
        });
    }
    // Numstat records: "added\tremoved\tpath" or, for a rename,
    // "added\tremoved\t" followed by the old and new path records.
    let mut records = numstat.split('\0');
    while let Some(record) = records.next() {
        let mut parts = record.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            records.next();
            records.next().unwrap_or_default()
        } else {
            path
        };
        if let Some(file) = files.iter_mut().find(|file| file.path == path) {
            file.binary = added == "-";
            file.added = added.parse().unwrap_or(0);
            file.removed = removed.parse().unwrap_or(0);
        }
    }
    files
}

fn parse_status(output: &str) -> GitStatus {
    let mut status = GitStatus {
        branch: None,
        head: None,
        upstream: None,
        ahead: 0,
        behind: 0,
        base: None,
        on_default_branch: false,
        remote: None,
        changed_files: 0,
        conflicted_files: 0,
        in_progress: None,
        hosting: None,
        host_branch: None,
    };
    let mut records = output.split('\0');
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix("# ") {
            let (key, value) = header.split_once(' ').unwrap_or((header, ""));
            match key {
                "branch.oid" if value != "(initial)" => status.head = Some(value.to_owned()),
                "branch.head" if value != "(detached)" => status.branch = Some(value.to_owned()),
                "branch.upstream" => status.upstream = Some(value.to_owned()),
                "branch.ab" => {
                    for part in value.split_whitespace() {
                        if let Some(ahead) = part.strip_prefix('+') {
                            status.ahead = ahead.parse().unwrap_or(0);
                        } else if let Some(behind) = part.strip_prefix('-') {
                            status.behind = behind.parse().unwrap_or(0);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        match record.as_bytes().first() {
            Some(b'1' | b'?') => status.changed_files += 1,
            Some(b'2') => {
                status.changed_files += 1;
                // A rename record is followed by the original path.
                records.next();
            }
            Some(b'u') => {
                status.changed_files += 1;
                status.conflicted_files += 1;
            }
            _ => {}
        }
    }
    status
}

fn parse_counts(counts: &str) -> Option<(u32, u32)> {
    let mut parts = counts.split_whitespace();
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

fn same_message(committed: &str, message: &str) -> bool {
    let normalize = |text: &str| {
        text.lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned()
    };
    normalize(committed) == normalize(message)
}

/// Removes `user:password@` from an HTTP remote so tokens never reach a
/// client or an event.
fn strip_credentials(url: &str) -> String {
    let url = url.trim();
    if let Some((scheme, rest)) = url.split_once("://")
        && let Some((authority, path)) = rest.split_once('/').or(Some((rest, "")))
        && let Some((_, host)) = authority.rsplit_once('@')
        && scheme.starts_with("http")
    {
        return if path.is_empty() {
            format!("{scheme}://{host}")
        } else {
            format!("{scheme}://{host}/{path}")
        };
    }
    url.to_owned()
}

fn classify_commit_failure(detail: &str) -> GitFailure {
    let lower = detail.to_lowercase();
    let kind = if lower.contains("nothing to commit") || lower.contains("no changes added") {
        GitFailureKind::NothingToCommit
    } else if lower.contains("please tell me who you are")
        || lower.contains("author identity unknown")
        || lower.contains("unable to auto-detect email")
    {
        GitFailureKind::IdentityMissing
    } else {
        GitFailureKind::CommitRejected
    };
    let message = match kind {
        GitFailureKind::IdentityMissing => {
            "Git needs your name and email. Set user.name and user.email, then commit again."
                .to_owned()
        }
        _ => failure_text(detail, "Git refused the commit."),
    };
    GitFailure::new(kind, message)
}

fn classify_push_failure(detail: &str) -> GitFailure {
    let lower = detail.to_lowercase();
    let kind = if lower.contains("[rejected]")
        || lower.contains("non-fast-forward")
        || lower.contains("fetch first")
    {
        GitFailureKind::Diverged
    } else if lower.contains("authentication failed")
        || lower.contains("could not read username")
        || lower.contains("could not read password")
        || lower.contains("terminal prompts disabled")
        || lower.contains("permission denied")
        || lower.contains("invalid username or password")
        || lower.contains("403")
    {
        GitFailureKind::AuthRequired
    } else if lower.contains("[remote rejected]") || lower.contains("pre-push hook") {
        GitFailureKind::PushRejected
    } else if lower.contains("does not appear to be a git repository")
        || lower.contains("no such remote")
    {
        GitFailureKind::NoRemote
    } else if lower.contains("could not resolve host")
        || lower.contains("connection refused")
        || lower.contains("connection timed out")
        || lower.contains("network is unreachable")
        || lower.contains("unable to access")
    {
        GitFailureKind::Network
    } else {
        GitFailureKind::PushRejected
    };
    let message = match kind {
        GitFailureKind::Diverged => "The remote branch has commits this branch doesn’t. \
             Pull or rebase onto it, then push again."
            .to_owned(),
        GitFailureKind::AuthRequired => "Git couldn’t sign in to the remote. \
             Check your credentials or SSH key, then push again."
            .to_owned(),
        _ => failure_text(detail, "The remote refused the push."),
    };
    GitFailure::new(kind, message)
}

/// Git's own explanation, without its `hint:` lines and capped in length.
fn failure_text(detail: &str, fallback: &str) -> String {
    let text = detail
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("hint:"))
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() {
        return fallback.to_owned();
    }
    let cut = text.floor_char_boundary(2000);
    text[..cut].to_owned()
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

/// Trimmed stdout of a successful command, or None.
async fn read(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = git(cwd, args).await.ok()?;
    (output.status == Some(0)).then(|| output.stdout.trim().to_owned())
}

struct Output {
    /// None when the process was killed by a signal.
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Output {
    fn success(self) -> Result<String, GitFailure> {
        if self.status == Some(0) {
            Ok(self.stdout)
        } else {
            Err(GitFailure::new(
                GitFailureKind::Other,
                failure_text(&self.detail(), "Git failed."),
            ))
        }
    }

    /// Everything Git said: push reports rejections on stdout with
    /// `--porcelain`, and commit prints "nothing to commit" there.
    fn detail(&self) -> String {
        [self.stderr.trim(), self.stdout.trim()]
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

struct Options<'a> {
    timeout: Duration,
    stdin: Option<&'a [u8]>,
    env: &'a [(&'a str, &'a OsStr)],
}

impl<'a> Options<'a> {
    fn read() -> Self {
        Self {
            timeout: READ_TIMEOUT,
            stdin: None,
            env: &[],
        }
    }

    fn env(mut self, env: &'a [(&'a str, &'a OsStr)]) -> Self {
        self.env = env;
        self
    }
}

async fn git(cwd: &Path, args: &[&str]) -> Result<Output, GitFailure> {
    git_with(cwd, args, Options::read()).await
}

// Inherited variables that would redirect or corrupt an operation when the
// server's own environment carries them, like a shell that exported GIT_DIR.
// Identity, ssh and credential variables stay: they are user configuration.
pub(crate) const SCRUBBED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
];

async fn git_with(cwd: &Path, args: &[&str], options: Options<'_>) -> Result<Output, GitFailure> {
    let mut command = tokio::process::Command::new("git");
    command
        .args(["--no-optional-locks", "-c", "core.quotePath=false"])
        .args(args)
        .current_dir(cwd)
        // Nothing can answer a prompt: fail instead of waiting for one.
        .env("GIT_TERMINAL_PROMPT", "0")
        // Stable English messages, so failures can be classified.
        .env_remove("LC_ALL")
        .env("LC_MESSAGES", "C")
        .stdin(if options.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for key in SCRUBBED_ENV {
        // An operation's own env is applied below and still wins.
        command.env_remove(key);
    }
    for (key, value) in options.env {
        command.env(key, value);
    }
    let mut child = command.spawn().map_err(|error| {
        GitFailure::new(GitFailureKind::Other, format!("Couldn’t run git: {error}"))
    })?;
    if let Some(input) = options.stdin
        && let Some(mut stdin) = child.stdin.take()
    {
        stdin
            .write_all(input)
            .await
            .map_err(|error| GitFailure::new(GitFailureKind::Other, error.to_string()))?;
    }
    let output = tokio::time::timeout(options.timeout, child.wait_with_output())
        .await
        .map_err(|_| {
            GitFailure::new(
                GitFailureKind::TimedOut,
                format!(
                    "git {} didn’t finish within {} seconds.",
                    args.first().copied().unwrap_or_default(),
                    options.timeout.as_secs()
                ),
            )
        })?
        .map_err(|error| GitFailure::new(GitFailureKind::Other, error.to_string()))?;
    Ok(Output {
        status: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_status_counts_changes_and_tracking() {
        let output = "# branch.oid 1234\0# branch.head feature\0# branch.upstream origin/feature\0\
                      # branch.ab +2 -1\0\
                      1 .M N... 100644 100644 100644 aa bb src/a b.rs\0\
                      2 R. N... 100644 100644 100644 aa bb R100 new.rs\0old.rs\0\
                      u UU N... 100644 100644 100644 100644 aa bb cc both.rs\0\
                      ? notes.md\0";
        let status = parse_status(output);
        assert_eq!(status.branch.as_deref(), Some("feature"));
        assert_eq!(status.head.as_deref(), Some("1234"));
        assert_eq!(status.upstream.as_deref(), Some("origin/feature"));
        assert_eq!((status.ahead, status.behind), (2, 1));
        assert_eq!(status.changed_files, 4);
        assert_eq!(status.conflicted_files, 1);

        let detached = parse_status("# branch.oid (initial)\0# branch.head (detached)\0");
        assert_eq!((detached.branch, detached.head), (None, None));
    }

    #[test]
    fn diff_files_pair_names_with_line_counts() {
        let names = "M\0src/a b.rs\0R087\0old.rs\0new.rs\0A\0logo.png\0D\0gone.rs\0";
        let numstat = "3\t1\tsrc/a b.rs\0".to_owned()
            + "2\t2\t\0old.rs\0new.rs\0"
            + "-\t-\tlogo.png\0"
            + "0\t7\tgone.rs\0";
        let files = parse_diff_files(names, &numstat);
        assert_eq!(files.len(), 4);
        assert_eq!((files[0].added, files[0].removed), (3, 1));
        assert_eq!(files[1].change, FileChange::Renamed);
        assert_eq!(files[1].previous_path.as_deref(), Some("old.rs"));
        assert_eq!(files[1].path, "new.rs");
        assert_eq!((files[1].added, files[1].removed), (2, 2));
        assert!(files[2].binary);
        assert_eq!(files[3].change, FileChange::Deleted);
        assert_eq!(files[3].removed, 7);
    }

    #[test]
    fn credentials_never_leave_a_remote_url() {
        assert_eq!(
            strip_credentials("https://x-access-token:ghp_secret@github.com/o/r.git"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            strip_credentials("git@github.com:o/r.git"),
            "git@github.com:o/r.git"
        );
        assert_eq!(
            strip_credentials("https://github.com/o/r"),
            "https://github.com/o/r"
        );
    }

    #[test]
    fn push_failures_say_what_to_do_next() {
        let diverged = classify_push_failure(
            "To ../remote.git\n ! [rejected]        feature -> feature (fetch first)\nhint: Updates were rejected",
        );
        assert_eq!(diverged.kind, GitFailureKind::Diverged);
        assert_eq!(
            classify_push_failure(
                "fatal: could not read Username for 'https://github.com': terminal prompts disabled"
            )
            .kind,
            GitFailureKind::AuthRequired
        );
        assert_eq!(
            classify_push_failure("git@github.com: Permission denied (publickey).").kind,
            GitFailureKind::AuthRequired
        );
        assert_eq!(
            classify_push_failure(
                " ! [remote rejected] feature -> feature (pre-receive hook declined)"
            )
            .kind,
            GitFailureKind::PushRejected
        );
        assert_eq!(
            classify_push_failure(
                "fatal: unable to access 'https://x/': Could not resolve host: x"
            )
            .kind,
            GitFailureKind::Network
        );
    }

    #[test]
    fn large_patches_are_cut_between_files() {
        let file = |name: &str| format!("diff --git a/{name} b/{name}\n+{}\n", "x".repeat(1024));
        let patch = (0..(MAX_PATCH_BYTES / 1024 + 8))
            .map(|index| file(&format!("f{index}")))
            .collect::<String>();
        let (clipped, truncated) = clip_patch(patch, MAX_PATCH_BYTES);
        assert!(truncated);
        assert!(clipped.len() <= MAX_PATCH_BYTES);
        assert!(clipped.ends_with('\n'));
        assert!(!clipped.ends_with("diff --git"));
    }
}
