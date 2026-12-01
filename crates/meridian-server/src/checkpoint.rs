//! Durable git snapshots used to attribute each turn's filesystem changes.
//!
//! Checkpoints never use the project's own git index or refs. Each project gets
//! a hidden bare repository under Meridian's data directory and each thread gets
//! a ref inside it. A temporary index is used to stage the complete worktree.

use meridian_core::domain::CheckpointFile;
use meridian_core::ids::{ProjectId, RunId, ThreadId};
use meridian_core::orchestration::CheckpointCapture;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Clone)]
pub struct CheckpointStore {
    root: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl CheckpointStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            lock: Arc::new(Mutex::new(())),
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
        let _guard = self.lock.lock().expect("checkpoint lock poisoned");
        match self.capture_inner(project_id, workspace_root, thread_id, run_id) {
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

    fn capture_inner(
        &self,
        project_id: &ProjectId,
        workspace_root: &str,
        thread_id: &ThreadId,
        run_id: &RunId,
    ) -> Result<CheckpointCapture, String> {
        let workspace = PathBuf::from(workspace_root);
        if !workspace.is_dir() {
            return Err(format!("workspace does not exist: {workspace_root}"));
        }
        let repo = self.project_repo(project_id);
        if let Some(parent) = repo.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if !repo.join("HEAD").exists() {
            run(Command::new("git").arg("init").arg("--bare").arg(&repo))?;
        }
        let base = Base {
            repo: repo.clone(),
            workspace,
        };
        base.git(&["add", "-A"], true)?;
        let tree = base.git_stdout(&["write-tree"], false)?;
        let reference = format!("refs/heads/thread-{}", thread_id.as_str());
        let parent = base.git_optional_stdout(&["rev-parse", "--verify", &reference], false)?;
        let unchanged = if let Some(parent) = parent.as_deref() {
            base.git_optional_stdout(&["rev-parse", &format!("{parent}^{{tree}}")], false)?
                .as_deref()
                == Some(tree.as_str())
        } else {
            false
        };
        let commit = if unchanged {
            parent.clone().expect("unchanged implies parent")
        } else {
            let mut args = vec!["commit-tree".to_owned(), tree.clone()];
            if let Some(parent) = parent.as_deref() {
                args.push("-p".to_owned());
                args.push(parent.to_owned());
            }
            args.push("-m".to_owned());
            args.push(format!("Meridian checkpoint {}", run_id.as_str()));
            let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
            let commit = base.git_stdout_env(&refs, false)?;
            base.git(&["update-ref", &reference, &commit], false)?;
            commit
        };
        let base_commit = parent.clone().unwrap_or_else(|| EMPTY_TREE.to_owned());
        let stat_output =
            base.git_stdout(&["diff", "--numstat", &base_commit, &commit, "--"], false)?;
        let files = parse_numstat(&stat_output);
        let diff = base.git_stdout(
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
        Ok(CheckpointCapture {
            commit_id: Some(commit),
            parent_commit_id: parent,
            files,
            diff: Some(diff),
            error: None,
        })
    }

    fn project_repo(&self, project_id: &ProjectId) -> PathBuf {
        self.root.join(project_id.as_str()).join("git")
    }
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
            .env("GIT_AUTHOR_NAME", "Meridian")
            .env("GIT_AUTHOR_EMAIL", "meridian@localhost")
            .env("GIT_COMMITTER_NAME", "Meridian")
            .env("GIT_COMMITTER_EMAIL", "meridian@localhost");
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

    fn git_stdout_env(&self, args: &[&str], with_index: bool) -> Result<String, String> {
        self.git_stdout(args, with_index)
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
