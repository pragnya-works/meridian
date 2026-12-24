use super::command::{Options, git_with, read};
use super::status::status;
use super::{EMPTY_TREE, MAX_PATCH_BYTES, rev};
use meridian_core::git::{GitFailure, GitFailureKind};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiffScope {
    Uncommitted,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub against: Option<String>,
    pub files: Vec<DiffFile>,
    pub patch: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits: Option<u32>,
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

struct ScratchIndex {
    pub(super) file: tempfile::TempPath,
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

    pub(super) fn path(&self) -> &Path {
        &self.file
    }
}

async fn collect_diff(
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &OsStr)],
) -> Result<(Vec<DiffFile>, String, bool), GitFailure> {
    let run = |extra: &[&str]| {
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

pub(crate) fn clip_patch(patch: String, limit: usize) -> (String, bool) {
    if patch.len() <= limit {
        return (patch, false);
    }
    let cut = patch.floor_char_boundary(limit);
    let end = patch[..cut]
        .rfind("\ndiff --git ")
        .or_else(|| patch[..cut].rfind('\n'))
        .map_or(cut, |end| end + 1);
    (patch[..end].to_owned(), true)
}

pub(super) fn parse_diff_files(names: &str, numstat: &str) -> Vec<DiffFile> {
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
