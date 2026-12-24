//! Records one workspace, and the Git repositories inside it, as commits in
//! their shadow repositories.

use super::elsewhere::{Inside, Origin, origin, real};
use super::staging::{Base, UNTRACKED_FOLDERS, Unstaged, fit_patch};
use super::{
    Checkout, CheckpointStore, EMPTY_TREE, GC, UNUSED_INDEX, display_path, index_path,
    join_patches, join_relative, prefix_diff, private_folder,
};
use meridian_core::domain::CheckpointFile;
use meridian_core::orchestration::CheckpointCapture;
use meridian_core::revert::RepositorySnapshot;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What the repositories inside a workspace add to its snapshot.
#[derive(Default)]
pub(super) struct Nested {
    files: Vec<CheckpointFile>,
    diffs: Vec<String>,
    /// One line per repository for the outer commit message.
    state: Vec<String>,
    changed: bool,
    repositories: Vec<RepositorySnapshot>,
}

/// The commit that records a workspace as it is now.
pub(super) struct Snapshot {
    pub commit: String,
    parent: Option<String>,
    unchanged: bool,
}

impl CheckpointStore {
    /// Capture one workspace. Independent nested Git repositories are captured
    /// recursively into their own shadow repositories and excluded from the
    /// parent index; otherwise Git would represent them as unusable gitlinks or
    /// fail with `unpopulated submodule` errors. `key` names the shadow
    /// repository, and `inside` collects each repository captured.
    pub(super) fn capture_level(
        &self,
        checkout: &Checkout<'_>,
        workspace: &Path,
        key: &str,
        depth: usize,
        inside: &mut Vec<Inside>,
    ) -> Result<CheckpointCapture, String> {
        if depth > 8 {
            return Err("nested repository depth exceeds checkpoint limit".to_owned());
        }
        private_folder(&self.root)
            .map_err(|error| format!("cannot protect the snapshot folder: {error}"))?;
        inside.push(Inside {
            key: key.to_owned(),
            path: real(workspace),
        });

        let repositories = find_nested_repositories(workspace)?;
        let nested = self.capture_nested(checkout, workspace, &repositories, key, depth, inside)?;

        let repo = self.repository(checkout.project_id, key);
        open_shadow(&repo)?;
        let base = Base {
            index: index_path(&repo, checkout.root),
            repo: repo.clone(),
            workspace: workspace.to_owned(),
            objects: None,
        };
        base.isolate()?;
        let untracked_folders = !workspace.join(".git").exists();
        let tree = self.write_tree(&base, &repositories, untracked_folders)?;
        let snapshot = commit_snapshot(&base, checkout, &tree, &nested)?;
        if !checkout.summarize || snapshot.unchanged {
            return Ok(CheckpointCapture {
                commit_id: Some(snapshot.commit),
                parent_commit_id: snapshot.parent,
                ..CheckpointCapture::default()
            });
        }
        let (before, base) = match snapshot.parent.as_deref() {
            Some(parent) => (
                base.tree_without_ignored(parent, &tree, untracked_folders)?,
                base,
            ),
            // New since the turn began. A worktree or clone brought files the
            // turn did not write.
            None => match checkout.since.and_then(|since| origin(workspace, since)) {
                Some(Origin::Commit(commit)) => base.before_turn(&tree, &commit, self.limits)?,
                Some(Origin::Empty) | None => (EMPTY_TREE.to_owned(), base),
            },
        };
        let capture = self.describe(&base, &before, snapshot, nested)?;
        if let Err(error) = base.git(&GC, false) {
            tracing::warn!(%error, "checkpoint repository maintenance failed");
        }
        drop_unused_indexes(&repo);
        Ok(capture)
    }

    fn capture_nested(
        &self,
        checkout: &Checkout<'_>,
        workspace: &Path,
        repositories: &[PathBuf],
        key: &str,
        depth: usize,
        inside: &mut Vec<Inside>,
    ) -> Result<Nested, String> {
        let mut nested = Nested::default();
        for nested_path in repositories {
            let nested_relative = &display_path(nested_path);
            let child_key = join_relative(key, nested_relative);
            let path = workspace.join(nested_path);
            let child = self.capture_level(checkout, &path, &child_key, depth + 1, inside)?;
            nested.changed |= child.commit_id != child.parent_commit_id;
            nested
                .repositories
                .extend(changed_repositories(nested_relative, &child_key, &child));
            nested.state.push(format!(
                "{} {} {}",
                child_key,
                child.commit_id.as_deref().unwrap_or("none"),
                child.parent_commit_id.as_deref().unwrap_or("none")
            ));
            if let Some(diff) = child.diff.as_deref() {
                nested.diffs.push(prefix_diff(diff, nested_relative));
            }
            nested.files.extend(child.files.into_iter().map(|mut file| {
                file.path = join_relative(nested_relative, &file.path);
                file
            }));
        }
        Ok(nested)
    }

    /// Stages the workspace and returns the tree it makes.
    pub(super) fn write_tree(
        &self,
        base: &Base,
        nested: &[PathBuf],
        untracked_folders: bool,
    ) -> Result<String, String> {
        let write_tree = || {
            base.stage(nested, untracked_folders, self.limits)?;
            Ok(base.git_stdout(&["write-tree"], true)?)
        };
        let tree = match write_tree() {
            // Git killed midway leaves a lock, a crash can damage the file,
            // and garbage collection drops objects only this index names.
            // Each would fail every later snapshot, so start the index over.
            Err(Unstaged::Git(error)) => {
                tracing::warn!(%error, "rebuilding a snapshot index");
                base.discard_index();
                write_tree()
            }
            result => result,
        }?;
        Ok(tree)
    }

    /// The files and patch between `before` and the snapshot.
    fn describe(
        &self,
        base: &Base,
        before: &str,
        snapshot: Snapshot,
        nested: Nested,
    ) -> Result<CheckpointCapture, String> {
        // `diff-tree` ignores the user's diff settings, such as `noprefix`,
        // and a rename reads as one file gone and one new.
        let stat_output = base.git_bytes(
            &[
                "diff-tree",
                "-r",
                "-z",
                "--numstat",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                before,
                &snapshot.commit,
            ],
            None,
            false,
        )?;
        let mut files = parse_numstat(&String::from_utf8_lossy(&stat_output));
        files.extend(nested.files);
        files.sort_by(|left, right| left.path.cmp(&right.path));
        let own_diff = base.git_patch(
            &[
                "diff-tree",
                "-r",
                "-p",
                "--no-color",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                before,
                &snapshot.commit,
            ],
            self.limits.diff_bytes,
        )?;
        let diff = join_patches(std::iter::once(own_diff).chain(nested.diffs));
        Ok(CheckpointCapture {
            commit_id: Some(snapshot.commit),
            parent_commit_id: snapshot.parent,
            files,
            diff: Some(fit_patch(&diff, self.limits.diff_bytes)),
            repositories: nested.repositories,
            ..CheckpointCapture::default()
        })
    }
}

/// The repository captured under `key` and those inside it, named from
/// `path`, where the capture changed them. One without an earlier snapshot is
/// left out: nothing tells how it was before.
pub(super) fn changed_repositories(
    path: &str,
    key: &str,
    capture: &CheckpointCapture,
) -> Vec<RepositorySnapshot> {
    let own = capture
        .parent_commit_id
        .clone()
        .zip(capture.commit_id.clone())
        .filter(|(before, after)| before != after)
        .map(|(before, after)| RepositorySnapshot {
            path: path.to_owned(),
            key: key.to_owned(),
            before,
            after,
        });
    let inside = capture.repositories.iter().map(|inner| RepositorySnapshot {
        path: join_relative(path, &inner.path),
        ..inner.clone()
    });
    own.into_iter().chain(inside).collect()
}

/// Creates the shadow repository if it is not there yet.
pub(super) fn open_shadow(repo: &Path) -> Result<(), String> {
    if let Some(parent) = repo.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if !repo.join("HEAD").exists() {
        let mut init = Command::new("git");
        // Without the user's template, which may install hooks.
        init.args(["init", "--bare", "--template="]).arg(repo);
        for key in crate::git::SCRUBBED_ENV {
            init.env_remove(key);
        }
        run(&mut init)?;
    }
    // Snapshots once rebuilt one shared index from scratch every time.
    let _ = std::fs::remove_file(repo.join("index"));
    Ok(())
}

/// Commits `tree` onto the thread's ref, unless nothing changed.
pub(super) fn commit_snapshot(
    base: &Base,
    checkout: &Checkout<'_>,
    tree: &str,
    nested: &Nested,
) -> Result<Snapshot, String> {
    let reference = &checkout.reference;
    let parent = base.git_optional_stdout(&["rev-parse", "--verify", reference], false)?;
    let same_tree = if let Some(parent) = parent.as_deref() {
        base.git_optional_stdout(&["rev-parse", &format!("{parent}^{{tree}}")], false)?
            .as_deref()
            == Some(tree)
    } else {
        false
    };
    if same_tree
        && !nested.changed
        && let Some(commit) = parent.clone()
    {
        return Ok(Snapshot {
            commit,
            parent,
            unchanged: true,
        });
    }
    let mut message = format!("Meridian checkpoint {}", checkout.run_id.as_str());
    if !nested.state.is_empty() {
        message.push_str("\n\nNested checkpoint refs:\n");
        message.push_str(&nested.state.join("\n"));
    }
    let mut args = vec!["commit-tree", tree];
    if let Some(parent) = parent.as_deref() {
        args.extend(["-p", parent]);
    }
    args.extend(["-m", &message]);
    let commit = base.git_stdout(&args, false)?;
    // As with the index: only a Git that was killed leaves this.
    let _ = std::fs::remove_file(base.repo.join(format!("{reference}.lock")));
    base.git(&["update-ref", reference, &commit], false)?;
    Ok(Snapshot {
        commit,
        parent,
        unchanged: false,
    })
}

fn drop_unused_indexes(repo: &Path) {
    let Ok(entries) = std::fs::read_dir(repo) else {
        return;
    };
    for entry in entries.flatten() {
        let unused = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > UNUSED_INDEX));
        if unused && entry.file_name().to_string_lossy().starts_with("index-") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub(super) fn find_nested_repositories(workspace: &Path) -> Result<Vec<PathBuf>, String> {
    let mut nested = Vec::new();
    scan_nested(workspace, workspace, 0, &mut nested)?;
    nested.sort();
    Ok(nested)
}

fn scan_nested(
    root: &Path,
    directory: &Path,
    depth: usize,
    output: &mut Vec<PathBuf>,
) -> Result<(), String> {
    if depth > 8 {
        return Ok(());
    }
    if directory.join(".git").exists() && directory != root {
        let relative = directory.strip_prefix(root).map_err(|e| e.to_string())?;
        output.push(relative.to_owned());
        return Ok(());
    }
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        // Git cannot read it either, or it went away during the scan.
        Err(error)
            if directory != root
                && matches!(
                    error.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound
                ) =>
        {
            return Ok(());
        }
        Err(error) => return Err(format!("cannot scan {}: {error}", directory.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" || UNTRACKED_FOLDERS.contains(&name.as_str()) {
            continue;
        }
        scan_nested(root, &entry.path(), depth + 1, output)?;
    }
    Ok(())
}

pub(super) fn run(command: &mut Command) -> Result<(), String> {
    let output = command
        .output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// Reads `git diff --numstat -z`: `added TAB removed TAB path NUL`, with
/// `-` counts for binary files.
fn parse_numstat(output: &str) -> Vec<CheckpointFile> {
    output
        .split('\0')
        .filter_map(|record| {
            let mut parts = record.splitn(3, '\t');
            let added = parts.next()?.trim().parse::<u32>().unwrap_or(0);
            let removed = parts.next()?.parse::<u32>().unwrap_or(0);
            let path = parts.next()?.to_owned();
            (!path.is_empty()).then_some(CheckpointFile {
                path,
                added_lines: added,
                removed_lines: removed,
            })
        })
        .collect()
}
