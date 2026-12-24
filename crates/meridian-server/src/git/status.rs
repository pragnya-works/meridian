use super::command::{git, read};
use super::failures::strip_credentials;
use super::{push_remote, rev, single_remote};
use meridian_core::git::{GitFailure, GitFailureKind};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug)]
pub struct Checkout<'a> {
    pub cwd: &'a Path,
    pub branch: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<BaseBranch>,
    pub on_default_branch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<GitRemote>,
    pub changed_files: u32,
    pub conflicted_files: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_progress: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosting: Option<crate::hosting::HostingInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_branch: Option<HostBranch>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBranch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_pull_request: Option<meridian_core::git::PullRequestRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseBranch {
    pub name: String,
    pub reference: String,
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRemote {
    pub name: String,
    pub url: String,
}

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

pub(super) async fn default_branch(cwd: &Path, remote: Option<&str>) -> Option<(String, String)> {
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

pub(super) fn parse_status(output: &str) -> GitStatus {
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
