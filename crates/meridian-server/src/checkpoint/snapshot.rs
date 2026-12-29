use super::elsewhere::{Inside, Origin, origin, owner_git, real};
use super::history::{Head, Record, Unrecorded};
use super::patches::{display_path, join_patches, prefix_diff};
use super::staging::{Base, UNTRACKED_FOLDERS, Unstaged, fit_patch};
use super::{
    Checkout, CheckpointStore, EMPTY_TREE, GC, Stage, UNUSED_INDEX, index_path, join_relative,
    private_folder,
};
use meridian_core::domain::CheckpointFile;
use meridian_core::ids::RunId;
use meridian_core::orchestration::CheckpointCapture;
use meridian_core::revert::RepositorySnapshot;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Default)]
pub(super) struct Nested {
    files: Vec<CheckpointFile>,
    diffs: Vec<String>,
    state: Vec<String>,
    changed: bool,
    repositories: Vec<RepositorySnapshot>,
}

pub(super) struct Snapshot {
    pub commit: String,
    parent: Option<String>,
    unchanged: bool,
}

impl CheckpointStore {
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
        let record = turn_record(&base, checkout)?;
        let mut snapshot = commit_snapshot(&base, checkout, &tree, &nested, &record)?;
        let stale = matches!(checkout.stage, Stage::After { .. })
            && depth > 0
            && base.recorded_by_another(snapshot.parent.as_deref(), checkout.run_id)?;
        if stale {
            snapshot.parent = None;
        }
        if matches!(checkout.stage, Stage::Before) || snapshot.unchanged {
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
            None => match checkout.since.and_then(|since| origin(workspace, since)) {
                Some(Origin::Commit(commit)) => base.before_turn(&tree, &commit, self.limits)?,
                None if stale => (snapshot.commit.clone(), base),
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
            if owner_git(&path, &["rev-parse", "--git-dir"]).is_none() {
                let folder = path.display();
                tracing::warn!(%folder, "leaving out a repository Git cannot read");
                continue;
            }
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
            Err(Unstaged::Git(error)) => {
                tracing::warn!(%error, "rebuilding a snapshot index");
                base.discard_index();
                write_tree()
            }
            result => result,
        }?;
        Ok(tree)
    }

    fn describe(
        &self,
        base: &Base,
        before: &str,
        snapshot: Snapshot,
        nested: Nested,
    ) -> Result<CheckpointCapture, String> {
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

impl Base {
    fn recorded_by_another(&self, commit: Option<&str>, run_id: &RunId) -> Result<bool, String> {
        let Some(commit) = commit else {
            return Ok(false);
        };
        let record = self.record(commit)?;
        Ok(record.is_none_or(|record| record.run != run_id.as_str()))
    }
}

pub(super) fn open_shadow(repo: &Path) -> Result<(), String> {
    if let Some(parent) = repo.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if !repo.join("HEAD").exists() {
        let mut init = Command::new("git");
        init.args(["init", "--bare", "--template="]).arg(repo);
        for key in crate::git::SCRUBBED_ENV {
            init.env_remove(key);
        }
        run(&mut init)?;
    }
    let _ = std::fs::remove_file(repo.join("index"));
    Ok(())
}

fn turn_record(base: &Base, checkout: &Checkout<'_>) -> Result<Record, String> {
    let mut record = Record {
        run: checkout.run_id.as_str().to_owned(),
        ..Record::default()
    };
    let Stage::After {
        shared,
        interrupted,
    } = checkout.stage
    else {
        record.head = Head::read(&base.workspace);
        if record.head.is_none()
            && base
                .workspace
                .join(".git")
                .try_exists()
                .map_err(|error| error.to_string())?
        {
            return Err("Could not read the repository before the turn.".into());
        }
        record.unrecorded = Some(Unrecorded::of(base)?);
        return Ok(record);
    };
    record.shared = shared;
    let parent = ["rev-parse", "--verify", &checkout.reference];
    let started = base
        .git_optional_stdout(&parent, false)?
        .map(|parent| base.record(&parent))
        .transpose()?
        .flatten()
        .filter(|started| started.unrecorded.is_some() && started.run == record.run);
    record.head = Head::read(&base.workspace);
    if let Some(started) = started {
        record.interrupted = interrupted;
        record.moved = started
            .head
            .is_some_and(|head| head.moved(&base.workspace, record.head.as_ref()));
    }
    Ok(record)
}

pub(super) fn commit_snapshot(
    base: &Base,
    checkout: &Checkout<'_>,
    tree: &str,
    nested: &Nested,
    record: &Record,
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
    let keeps_parent = matches!(checkout.stage, Stage::After { .. }) && !record.moved;
    if keeps_parent
        && same_tree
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
    let message = record.message(&message)?;
    let mut args = vec!["commit-tree", tree];
    if let Some(parent) = parent.as_deref() {
        args.extend(["-p", parent]);
    }
    args.extend(["-F", "-"]);
    let commit = base.git_bytes(&args, Some(message.as_bytes()), false)?;
    let commit = String::from_utf8_lossy(&commit).trim().to_owned();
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
