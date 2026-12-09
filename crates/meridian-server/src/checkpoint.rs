//! Durable git snapshots used to attribute each turn's filesystem changes.
//!
//! Checkpoints never use the project's own git index or refs. Each project gets
//! a hidden bare repository under Meridian's data directory and each thread gets
//! a ref inside it. A temporary index is used to stage the complete worktree.

use meridian_core::domain::CheckpointFile;
use meridian_core::ids::{ProjectId, RunId, ThreadId};
use meridian_core::orchestration::CheckpointCapture;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Clone)]
pub struct CheckpointStore {
    root: PathBuf,
    project_locks: Arc<Mutex<HashMap<ProjectId, Arc<Mutex<()>>>>>,
}

impl CheckpointStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            project_locks: Arc::default(),
        }
    }

    /// Capture all non-ignored files in the workspace. Errors are returned in
    /// the capture so they become durable, visible checkpoint state rather than
    /// only a worker log line.
    pub fn capture(
        &self,
        project_id: &ProjectId,
        workspace_root: &str,
        thread_id: &ThreadId,
        run_id: &RunId,
    ) -> CheckpointCapture {
        self.capture_snapshot(project_id, workspace_root, thread_id, run_id, true)
    }

    /// Record the comparison point before the agent can edit. There is no
    /// user-facing patch to compute against the previous turn at this point.
    pub fn capture_baseline(
        &self,
        project_id: &ProjectId,
        workspace_root: &str,
        thread_id: &ThreadId,
        run_id: &RunId,
    ) -> CheckpointCapture {
        self.capture_snapshot(project_id, workspace_root, thread_id, run_id, false)
    }

    fn capture_snapshot(
        &self,
        project_id: &ProjectId,
        workspace_root: &str,
        thread_id: &ThreadId,
        run_id: &RunId,
        summarize: bool,
    ) -> CheckpointCapture {
        let lock = self.project_lock(project_id);
        let _guard = lock.lock().expect("checkpoint lock poisoned");
        match self.capture_inner(project_id, workspace_root, thread_id, run_id, summarize) {
            Ok(capture) => capture,
            Err(error) => CheckpointCapture {
                commit_id: None,
                parent_commit_id: None,
                files: vec![],
                diff: None,
                error: Some(error),
            },
        }
    }

    /// Drops a deleted thread's refs from the project's shadow repositories.
    /// A repository no other thread references is removed; otherwise Git's
    /// automatic garbage collection reclaims the unreachable snapshots.
    pub fn delete_thread(
        &self,
        project_id: &ProjectId,
        thread_id: &ThreadId,
    ) -> Result<(), String> {
        let lock = self.project_lock(project_id);
        let _guard = lock.lock().expect("checkpoint lock poisoned");
        let project = self.root.join(project_id.as_str());
        let mut repositories = vec![project.join("git")];
        match std::fs::read_dir(project.join("nested")) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry.map_err(|e| e.to_string())?;
                    repositories.push(entry.path().join("git"));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        let reference = format!("refs/heads/thread-{}", thread_id.as_str());
        let mut failures = vec![];
        for repo in repositories
            .into_iter()
            .filter(|repo| repo.join("HEAD").exists())
        {
            let base = Base {
                workspace: repo.clone(),
                repo: repo.clone(),
            };
            let result = base
                .git(&["update-ref", "-d", &reference], false)
                .and_then(|()| base.git_stdout(&["for-each-ref", "--count=1"], false))
                .and_then(|remaining| {
                    if remaining.is_empty() {
                        std::fs::remove_dir_all(&repo).map_err(|e| e.to_string())
                    } else {
                        base.git(&["gc", "--auto", "--quiet"], false)
                    }
                });
            if let Err(error) = result {
                failures.push(format!("{}: {error}", repo.display()));
            }
        }
        // Leave no empty directories behind; non-empty ones stay.
        if let Ok(entries) = std::fs::read_dir(project.join("nested")) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_dir(entry.path());
            }
        }
        let _ = std::fs::remove_dir(project.join("nested"));
        let _ = std::fs::remove_dir(&project);
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }

    fn project_lock(&self, project_id: &ProjectId) -> Arc<Mutex<()>> {
        self.project_locks
            .lock()
            .expect("checkpoint lock map poisoned")
            .entry(project_id.clone())
            .or_default()
            .clone()
    }

    fn capture_inner(
        &self,
        project_id: &ProjectId,
        workspace_root: &str,
        thread_id: &ThreadId,
        run_id: &RunId,
        summarize: bool,
    ) -> Result<CheckpointCapture, String> {
        let workspace = PathBuf::from(workspace_root);
        if !workspace.is_dir() {
            return Err(format!("workspace does not exist: {workspace_root}"));
        }
        self.capture_level(
            project_id,
            &workspace,
            thread_id,
            run_id,
            ("", 0),
            summarize,
        )
    }

    /// Capture one workspace. Independent nested Git repositories are captured
    /// recursively into their own shadow repositories and excluded from the
    /// parent index; otherwise Git would represent them as unusable gitlinks or
    /// fail with `unpopulated submodule` errors.
    fn capture_level(
        &self,
        project_id: &ProjectId,
        workspace: &PathBuf,
        thread_id: &ThreadId,
        run_id: &RunId,
        scope: (&str, usize),
        summarize: bool,
    ) -> Result<CheckpointCapture, String> {
        let (relative_workspace, depth) = scope;
        if depth > 8 {
            return Err("nested repository depth exceeds checkpoint limit".to_owned());
        }

        let nested = find_nested_repositories(workspace)?;
        let mut nested_files = Vec::new();
        let mut nested_diffs = Vec::new();
        let mut nested_state = Vec::new();
        let mut nested_changed = false;
        for nested_relative in &nested {
            let child_workspace = workspace.join(nested_relative);
            let child_key = join_relative(relative_workspace, nested_relative);
            let child = self.capture_level(
                project_id,
                &child_workspace,
                thread_id,
                run_id,
                (&child_key, depth + 1),
                summarize,
            )?;
            nested_changed |= child.commit_id != child.parent_commit_id;
            nested_state.push(format!(
                "{} {} {}",
                child_key,
                child.commit_id.as_deref().unwrap_or("none"),
                child.parent_commit_id.as_deref().unwrap_or("none")
            ));
            if let Some(diff) = child.diff.as_deref() {
                nested_diffs.push(prefix_diff(diff, nested_relative));
            }
            nested_files.extend(child.files.into_iter().map(|mut file| {
                file.path = join_relative(nested_relative, &file.path);
                file
            }));
        }

        let repo = self.repository(project_id, relative_workspace);
        if let Some(parent) = repo.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if !repo.join("HEAD").exists() {
            let mut init = Command::new("git");
            init.arg("init").arg("--bare").arg(&repo);
            for key in crate::git::SCRUBBED_ENV {
                init.env_remove(key);
            }
            run(&mut init)?;
        }
        // The index is only a staging scratchpad. Rebuilding it prevents stale
        // gitlinks or deleted nested repositories from contaminating later turns.
        let _ = std::fs::remove_file(repo.join("index"));
        let base = Base {
            repo: repo.clone(),
            workspace: workspace.clone(),
        };
        let mut add_args = vec![
            "add".to_owned(),
            "-A".to_owned(),
            "--".to_owned(),
            ".".to_owned(),
        ];
        for nested_relative in &nested {
            add_args.push(format!(":(exclude){nested_relative}"));
        }
        let add_refs = add_args.iter().map(String::as_str).collect::<Vec<_>>();
        base.git(&add_refs, true)?;
        let tree = base.git_stdout(&["write-tree"], false)?;
        let reference = format!("refs/heads/thread-{}", thread_id.as_str());
        let parent = base.git_optional_stdout(&["rev-parse", "--verify", &reference], false)?;
        let same_tree = if let Some(parent) = parent.as_deref() {
            base.git_optional_stdout(&["rev-parse", &format!("{parent}^{{tree}}")], false)?
                .as_deref()
                == Some(tree.as_str())
        } else {
            false
        };
        let unchanged = same_tree && !nested_changed;
        let commit = if unchanged {
            parent.clone().expect("unchanged implies parent")
        } else {
            let mut message = format!("Meridian checkpoint {}", run_id.as_str());
            if !nested_state.is_empty() {
                message.push_str("\n\nNested checkpoint refs:\n");
                message.push_str(&nested_state.join("\n"));
            }
            let mut args = vec!["commit-tree".to_owned(), tree.clone()];
            if let Some(parent) = parent.as_deref() {
                args.push("-p".to_owned());
                args.push(parent.to_owned());
            }
            args.push("-m".to_owned());
            args.push(message);
            let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
            let commit = base.git_stdout(&refs, false)?;
            base.git(&["update-ref", &reference, &commit], false)?;
            commit
        };
        if !summarize || unchanged {
            return Ok(CheckpointCapture {
                commit_id: Some(commit),
                parent_commit_id: parent,
                files: vec![],
                diff: None,
                error: None,
            });
        }
        let base_commit = parent.clone().unwrap_or_else(|| EMPTY_TREE.to_owned());
        let stat_output =
            base.git_stdout(&["diff", "--numstat", &base_commit, &commit, "--"], false)?;
        let mut files = parse_numstat(&stat_output);
        files.extend(nested_files);
        files.sort_by(|left, right| left.path.cmp(&right.path));
        let own_diff = base.git_stdout(
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                &base_commit,
                &commit,
                "--",
            ],
            false,
        )?;
        let diff = std::iter::once(own_diff)
            .chain(nested_diffs)
            .filter(|diff| !diff.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        Ok(CheckpointCapture {
            commit_id: Some(commit),
            parent_commit_id: parent,
            files,
            diff: Some(diff),
            error: None,
        })
    }

    fn repository(&self, project_id: &ProjectId, relative_workspace: &str) -> PathBuf {
        if relative_workspace.is_empty() {
            return self.root.join(project_id.as_str()).join("git");
        }
        self.root
            .join(project_id.as_str())
            .join("nested")
            .join(stable_key(relative_workspace))
            .join("git")
    }
}

fn stable_key(path: &str) -> String {
    // 64-bit FNV-1a. This is not security-sensitive; it only gives nested
    // repositories stable, collision-resistant-enough directory names.
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in path.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn join_relative(prefix: &str, path: &str) -> String {
    if prefix.is_empty() {
        path.trim_matches('/').to_owned()
    } else {
        format!("{}/{}", prefix.trim_matches('/'), path.trim_matches('/'))
    }
}

fn prefix_diff(diff: &str, prefix: &str) -> String {
    diff.lines()
        .map(|line| {
            if let Some(rest) = line.strip_prefix("diff --git a/")
                && let Some((left, right)) = rest.split_once(" b/")
            {
                return format!(
                    "diff --git a/{} b/{}",
                    join_relative(prefix, left),
                    join_relative(prefix, right)
                );
            }
            if let Some(path) = line.strip_prefix("--- a/") {
                return format!("--- a/{}", join_relative(prefix, path));
            }
            if let Some(path) = line.strip_prefix("+++ b/") {
                return format!("+++ b/{}", join_relative(prefix, path));
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn find_nested_repositories(workspace: &PathBuf) -> Result<Vec<String>, String> {
    let mut nested = Vec::new();
    scan_nested(workspace, workspace, 0, &mut nested)?;
    nested.sort();
    Ok(nested)
}

fn scan_nested(
    root: &PathBuf,
    directory: &PathBuf,
    depth: usize,
    output: &mut Vec<String>,
) -> Result<(), String> {
    if depth > 8 {
        return Ok(());
    }
    if directory.join(".git").exists() && directory != root {
        let relative = directory
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        output.push(relative);
        return Ok(());
    }
    let entries = std::fs::read_dir(directory)
        .map_err(|e| format!("cannot scan {}: {e}", directory.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if matches!(
            name.as_str(),
            ".git" | "target" | "node_modules" | ".next" | "dist" | "build" | ".cache" | ".venv"
        ) {
            continue;
        }
        scan_nested(root, &entry.path(), depth + 1, output)?;
    }
    Ok(())
}

struct Base {
    repo: PathBuf,
    workspace: PathBuf,
}

impl Base {
    fn command(&self, args: &[&str], with_index: bool) -> Command {
        let mut command = Command::new("git");
        command
            .arg("--git-dir")
            .arg(&self.repo)
            .arg("--work-tree")
            .arg(&self.workspace)
            .args(args)
            // Variables inherited from the host shell would break the
            // exclude rules or redirect the repository. The GIT_INDEX_FILE
            // for the staging pass is set afterwards and still wins.
            .env("GIT_AUTHOR_NAME", "Meridian")
            .env("GIT_AUTHOR_EMAIL", "meridian@localhost")
            .env("GIT_COMMITTER_NAME", "Meridian")
            .env("GIT_COMMITTER_EMAIL", "meridian@localhost");
        for key in crate::git::SCRUBBED_ENV {
            command.env_remove(key);
        }
        if with_index {
            command.env("GIT_INDEX_FILE", self.repo.join("index"));
        }
        command
    }

    fn git(&self, args: &[&str], with_index: bool) -> Result<(), String> {
        let output = self
            .command(args, with_index)
            .output()
            .map_err(|e| format!("failed to run git: {e}"))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }

    fn git_stdout(&self, args: &[&str], with_index: bool) -> Result<String, String> {
        let output = self
            .command(args, with_index)
            .output()
            .map_err(|e| format!("failed to run git: {e}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            Err(format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }

    fn git_optional_stdout(
        &self,
        args: &[&str],
        with_index: bool,
    ) -> Result<Option<String>, String> {
        let output = self
            .command(args, with_index)
            .output()
            .map_err(|e| format!("failed to run git: {e}"))?;
        if output.status.success() {
            Ok(Some(
                String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            ))
        } else {
            Ok(None)
        }
    }
}

fn run(command: &mut Command) -> Result<(), String> {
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
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let added = parts.next()?.parse::<u32>().unwrap_or(0);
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

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_core::ids::{ProjectId, RunId, ThreadId};
    use tempfile::tempdir;

    #[test]
    fn captures_added_modified_deleted_and_untracked_files() {
        let temp = tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let checkpoints = temp.path().join("checkpoints");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("tracked.txt"), "before\n").unwrap();
        std::fs::write(workspace.join("ignored.log"), "ignored\n").unwrap();
        std::fs::write(workspace.join(".gitignore"), "ignored.log\n").unwrap();

        let store = CheckpointStore::new(&checkpoints);
        let project = ProjectId::new();
        let thread = ThreadId::new();
        let first = store.capture(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        );
        assert_eq!(first.error, None);
        assert_eq!(first.parent_commit_id, None);
        assert!(
            first
                .files
                .iter()
                .any(|file| file.path == "tracked.txt" && file.added_lines == 1)
        );
        assert!(!first.files.iter().any(|file| file.path == "ignored.log"));

        std::fs::write(workspace.join("tracked.txt"), "before\nafter\n").unwrap();
        std::fs::write(workspace.join("new.rs"), "fn main() {}\n").unwrap();
        std::fs::remove_file(workspace.join(".gitignore")).unwrap();
        let second = store.capture(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        );
        assert_eq!(second.error, None);
        assert_eq!(second.parent_commit_id, first.commit_id);
        assert!(
            second
                .files
                .iter()
                .any(|file| file.path == "tracked.txt" && file.added_lines == 1)
        );
        assert!(second.files.iter().any(|file| file.path == "new.rs"));
        assert!(
            second
                .files
                .iter()
                .any(|file| file.path == ".gitignore" && file.removed_lines == 1)
        );
        assert!(
            second
                .diff
                .as_deref()
                .is_some_and(|diff| diff.contains("+after") && diff.contains("diff --git"))
        );
    }

    #[test]
    fn captures_files_inside_nested_git_repositories() {
        let temp = tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let nested = workspace.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(workspace.join("root.txt"), "root\n").unwrap();
        std::fs::write(nested.join("lib.rs"), "one\n").unwrap();
        let mut init = Command::new("git");
        init.arg("init").arg("-q").arg(&nested);
        for key in crate::git::SCRUBBED_ENV {
            init.env_remove(key);
        }
        run(&mut init).unwrap();

        let store = CheckpointStore::new(temp.path().join("checkpoints"));
        let project = ProjectId::new();
        let thread = ThreadId::new();
        let first = store.capture_baseline(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        );
        assert_eq!(first.error, None);
        assert!(first.commit_id.is_some());
        assert!(first.files.is_empty());
        assert!(first.diff.is_none());

        std::fs::write(nested.join("lib.rs"), "one\ntwo\n").unwrap();
        let second = store.capture(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        );
        assert_eq!(second.error, None);
        assert!(
            second
                .files
                .iter()
                .any(|file| file.path == "nested/lib.rs" && file.added_lines == 1)
        );
        assert_eq!(second.files.len(), 1);
        let diff = second.diff.as_deref().unwrap_or_default();
        assert!(diff.contains("diff --git a/nested/lib.rs b/nested/lib.rs"));
        assert!(diff.contains("+two"));
    }

    #[test]
    fn repeated_capture_without_changes_produces_an_empty_diff() {
        let temp = tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("file.txt"), "same\n").unwrap();
        let store = CheckpointStore::new(temp.path().join("checkpoints"));
        let project = ProjectId::new();
        let thread = ThreadId::new();
        let first = store.capture(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        );
        let second = store.capture(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        );
        assert_eq!(second.error, None);
        assert_eq!(second.commit_id, first.commit_id);
        assert!(second.files.is_empty());
    }
}
