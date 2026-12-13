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

mod staging;

use staging::{Base, LIMITS, Limits, UNTRACKED_FOLDERS};

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// Inline, so no detached process outlives the call; cheap until loose
/// objects pile up.
const GC: [&str; 5] = ["-c", "gc.autoDetach=false", "gc", "--auto", "--quiet"];
#[derive(Clone)]
pub struct CheckpointStore {
    root: PathBuf,
    project_locks: Arc<Mutex<HashMap<ProjectId, Arc<Mutex<()>>>>>,
    limits: Limits,
}

impl CheckpointStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            project_locks: Arc::default(),
            limits: LIMITS,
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
    /// automatic garbage collection reclaims the unreachable snapshots. The
    /// staging indexes of the thread's own worktree go too: a large
    /// repository's index is megabytes.
    pub fn delete_thread(
        &self,
        project_id: &ProjectId,
        thread_id: &ThreadId,
        worktree_path: Option<&str>,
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
                index: repo.join("index"),
                repo: repo.clone(),
            };
            if let Some(worktree) = worktree_path {
                let _ = std::fs::remove_file(index_path(&repo, worktree));
            }
            let result = base
                .git(&["update-ref", "-d", &reference], false)
                .and_then(|()| base.git_stdout(&["for-each-ref", "--count=1"], false))
                .and_then(|remaining| {
                    if remaining.is_empty() {
                        std::fs::remove_dir_all(&repo).map_err(|e| e.to_string())
                    } else {
                        base.git(&GC, false)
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
            (workspace_root, "", 0),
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
        scope: (&str, &str, usize),
        summarize: bool,
    ) -> Result<CheckpointCapture, String> {
        let (root, relative_workspace, depth) = scope;
        if depth > 8 {
            return Err("nested repository depth exceeds checkpoint limit".to_owned());
        }

        let nested = find_nested_repositories(workspace)?;
        let mut nested_files = Vec::new();
        let mut nested_diffs = Vec::new();
        let mut nested_state = Vec::new();
        let mut nested_changed = false;
        for nested_relative in &nested {
            let child_key = join_relative(relative_workspace, nested_relative);
            let child = self.capture_level(
                project_id,
                &workspace.join(nested_relative),
                thread_id,
                run_id,
                (root, &child_key, depth + 1),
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
        // Snapshots once rebuilt one shared index from scratch every time.
        let _ = std::fs::remove_file(repo.join("index"));
        let base = Base {
            index: index_path(&repo, root),
            repo: repo.clone(),
            workspace: workspace.clone(),
        };
        base.stage(&nested, !workspace.join(".git").exists(), self.limits)?;
        let tree = base.git_stdout(&["write-tree"], true)?;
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
        let stat_output = base.git_stdout(
            &["diff", "--numstat", "-z", &base_commit, &commit, "--"],
            false,
        )?;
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
        let (diff, _) = crate::git::clip_patch(diff, self.limits.diff_bytes);
        if let Err(error) = base.git(&GC, false) {
            tracing::warn!(%error, "checkpoint repository maintenance failed");
        }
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

/// The staging index for the thread root `root` in one of the project's
/// shadow repositories. Each nested repository has its own shadow
/// repository, so the root alone tells their indexes apart.
fn index_path(repo: &std::path::Path, root: &str) -> PathBuf {
    repo.join(format!("index-{}", stable_key(root)))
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

/// Names a nested repository's files from the outer workspace. Only header
/// lines are rewritten: inside a hunk, `--- a/x` is a removed `-- a/x`.
fn prefix_diff(diff: &str, prefix: &str) -> String {
    let side = |line: &str, marker: &str, side: &str| {
        let quoted = format!("{marker}\"{side}");
        if let Some(path) = line.strip_prefix(quoted.as_str()) {
            return Some(format!("{quoted}{}", join_relative(prefix, path)));
        }
        line.strip_prefix(format!("{marker}{side}").as_str())
            .map(|path| format!("{marker}{side}{}", join_relative(prefix, path)))
    };
    let mut header = false;
    diff.lines()
        .map(|line| {
            if let Some(rest) = line.strip_prefix("diff --git ") {
                header = true;
                // Snapshots never detect renames, so both sides are one path.
                let half = rest.len().saturating_sub(1) / 2;
                if let (Some(left), Some(right)) = (rest.get(..half), rest.get(half + 1..))
                    && rest.as_bytes().get(half) == Some(&b' ')
                {
                    let left = side(left, "", "a/").unwrap_or_else(|| left.to_owned());
                    let right = side(right, "", "b/").unwrap_or_else(|| right.to_owned());
                    return format!("diff --git {left} {right}");
                }
                return line.to_owned();
            }
            if line.starts_with("@@") {
                header = false;
            }
            if header
                && let Some(line) = side(line, "--- ", "a/").or_else(|| side(line, "+++ ", "b/"))
            {
                return line;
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
        if name == ".git" || UNTRACKED_FOLDERS.contains(&name.as_str()) {
            continue;
        }
        scan_nested(root, &entry.path(), depth + 1, output)?;
    }
    Ok(())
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

    fn git_in(cwd: &std::path::Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        command.args(args).current_dir(cwd);
        for key in crate::git::SCRUBBED_ENV {
            command.env_remove(key);
        }
        let output = command
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    struct Case {
        _temp: tempfile::TempDir,
        workspace: PathBuf,
        data: PathBuf,
        store: CheckpointStore,
        project: ProjectId,
        thread: ThreadId,
    }

    impl Case {
        fn new(limits: Limits) -> Self {
            let temp = tempdir().unwrap();
            let workspace = temp.path().join("workspace");
            let data = temp.path().join("checkpoints");
            std::fs::create_dir_all(&workspace).unwrap();
            let mut store = CheckpointStore::new(&data);
            store.limits = limits;
            Self {
                _temp: temp,
                workspace,
                data,
                store,
                project: ProjectId::new(),
                thread: ThreadId::new(),
            }
        }

        fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
            let path = self.workspace.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }

        fn baseline(&self) -> CheckpointCapture {
            let capture = self.store.capture_baseline(
                &self.project,
                self.workspace.to_str().unwrap(),
                &self.thread,
                &RunId::new(),
            );
            assert_eq!(capture.error, None);
            capture
        }

        fn capture(&self) -> CheckpointCapture {
            self.store.capture(
                &self.project,
                self.workspace.to_str().unwrap(),
                &self.thread,
                &RunId::new(),
            )
        }

        fn paths(capture: &CheckpointCapture) -> Vec<&str> {
            capture
                .files
                .iter()
                .map(|file| file.path.as_str())
                .collect()
        }
    }

    #[test]
    fn a_nested_repository_the_parent_ignores_is_still_captured() {
        // `merlin` ignores its own nested repositories, as a real workspace
        // does; excluding an ignored path used to fail the whole capture.
        let case = Case::new(LIMITS);
        case.write("merlin/.gitignore", "/bonkers/\nvendor/\n");
        case.write("merlin/readme.md", "merlin\n");
        case.write("merlin/bonkers/lib.rs", "one\n");
        case.write("merlin/vendor/deep/lib.rs", "one\n");
        git_in(&case.workspace.join("merlin"), &["init", "-q"]);
        git_in(&case.workspace.join("merlin/bonkers"), &["init", "-q"]);
        git_in(&case.workspace.join("merlin/vendor/deep"), &["init", "-q"]);
        case.baseline();
        case.write("merlin/bonkers/lib.rs", "one\ntwo\n");
        case.write("merlin/vendor/deep/lib.rs", "one\ntwo\n");
        case.write("merlin/readme.md", "merlin\nmore\n");
        let capture = case.capture();
        assert_eq!(capture.error, None);
        assert_eq!(
            Case::paths(&capture),
            [
                "merlin/bonkers/lib.rs",
                "merlin/readme.md",
                "merlin/vendor/deep/lib.rs"
            ]
        );
    }

    #[test]
    fn a_kept_index_still_sees_same_size_rewrites() {
        let case = Case::new(LIMITS);
        case.write("a.txt", "aaaa\n");
        case.baseline();
        // Same size, same second: Git's racy-index check must catch it.
        case.write("a.txt", "bbbb\n");
        let first = case.capture();
        assert_eq!(Case::paths(&first), ["a.txt"]);
        case.write("a.txt", "cccc\n");
        let second = case.capture();
        assert_eq!(Case::paths(&second), ["a.txt"]);
        assert!(second.diff.as_deref().unwrap().contains("+cccc"));
        let unchanged = case.capture();
        assert!(unchanged.files.is_empty());
        assert_eq!(unchanged.commit_id, second.commit_id);
    }

    #[test]
    fn files_over_the_size_limit_are_recorded_by_size() {
        let limit = 64;
        let case = Case::new(Limits {
            file_bytes: limit,
            ..LIMITS
        });
        case.write("small.bin", vec![b'a'; limit as usize]);
        case.baseline();
        // Exactly at the limit is content; one byte over is a stand-in.
        case.write("small.bin", vec![b'b'; limit as usize]);
        case.write("big.bin", vec![b'c'; limit as usize + 1]);
        let capture = case.capture();
        assert_eq!(capture.error, None);
        assert_eq!(Case::paths(&capture), ["big.bin", "small.bin"]);
        let diff = capture.diff.as_deref().unwrap();
        assert!(
            diff.contains(&format!("+Size: {} bytes", limit + 1)),
            "{diff}"
        );
        assert!(
            !diff.contains(&"c".repeat(limit as usize)),
            "no content stored"
        );
        assert!(diff.contains(&format!("+{}", "b".repeat(limit as usize))));
        // Unchanged, the stand-in stays the same; grown, it changes; gone,
        // it is a deletion.
        assert!(case.capture().files.is_empty());
        case.write("big.bin", vec![b'c'; limit as usize + 2]);
        assert_eq!(Case::paths(&case.capture()), ["big.bin"]);
        std::fs::remove_file(case.workspace.join("big.bin")).unwrap();
        let removed = case.capture();
        assert_eq!(Case::paths(&removed), ["big.bin"]);
        assert!(removed.files[0].removed_lines > 0);
    }

    #[test]
    fn a_folder_with_too_many_changes_is_refused_at_the_limit() {
        let case = Case::new(Limits {
            changes: 3,
            ..LIMITS
        });
        for name in ["a", "b", "c"] {
            case.write(name, name);
        }
        case.baseline();
        for name in ["d", "e", "f"] {
            case.write(name, name);
        }
        assert_eq!(case.capture().error, None, "exactly at the limit is taken");
        for name in ["g", "h", "i", "j"] {
            case.write(name, name);
        }
        let refused = case.capture();
        assert!(
            refused
                .error
                .as_deref()
                .is_some_and(|error| error.contains("4 new or changed files")),
            "{refused:?}"
        );
    }

    #[test]
    fn dependency_folders_stay_out_only_where_no_repository_says_otherwise() {
        let case = Case::new(LIMITS);
        case.write("plain/node_modules/pkg/index.js", "x\n");
        case.write("plain/dist/app.js", "x\n");
        case.write("plain/app.js", "x\n");
        case.write("repo/dist/app.js", "x\n");
        case.write("repo/node_modules/pkg/index.js", "x\n");
        git_in(&case.workspace.join("repo"), &["init", "-q"]);
        let first = case.capture();
        assert_eq!(first.error, None);
        // A repository's own `.gitignore` decides; it has none here.
        assert_eq!(
            Case::paths(&first),
            [
                "plain/app.js",
                "repo/dist/app.js",
                "repo/node_modules/pkg/index.js"
            ]
        );
    }

    #[test]
    fn unusual_file_names_are_named_plainly() {
        let case = Case::new(LIMITS);
        case.baseline();
        case.write("café menu.txt", "x\n");
        case.write("tab\there.txt", "x\n");
        let capture = case.capture();
        assert_eq!(Case::paths(&capture), ["café menu.txt", "tab\there.txt"]);
        assert!(capture.diff.as_deref().unwrap().contains("b/café menu.txt"));
    }

    #[test]
    fn a_large_turn_keeps_every_file_but_cuts_the_patch() {
        let case = Case::new(Limits {
            diff_bytes: 2048,
            ..LIMITS
        });
        case.baseline();
        for index in 0..20 {
            case.write(&format!("f{index:02}.txt"), "line\n".repeat(50));
        }
        let capture = case.capture();
        assert_eq!(capture.files.len(), 20);
        let diff = capture.diff.as_deref().unwrap();
        assert!(diff.len() <= 2048);
        assert!(diff.starts_with("diff --git"));
        assert!(diff.matches("diff --git").count() < 20);
    }

    #[test]
    fn a_folder_that_becomes_a_repository_moves_to_its_own_snapshot() {
        let case = Case::new(LIMITS);
        case.write("lib/a.rs", "one\n");
        case.baseline();
        git_in(&case.workspace.join("lib"), &["init", "-q"]);
        case.write("lib/a.rs", "one\ntwo\n");
        let capture = case.capture();
        assert_eq!(capture.error, None);
        // The outer snapshot loses the folder and its own snapshot starts
        // with it, as when the index was rebuilt every time.
        assert_eq!(Case::paths(&capture), ["lib/a.rs", "lib/a.rs"]);
        std::fs::remove_dir_all(case.workspace.join("lib/.git")).unwrap();
        case.write("lib/a.rs", "one\ntwo\nthree\n");
        let back = case.capture();
        assert_eq!(back.error, None);
        assert!(Case::paths(&back).contains(&"lib/a.rs"));
    }

    #[test]
    fn nested_patches_are_prefixed_only_in_headers() {
        let diff = "diff --git a/q.sql b/q.sql\nindex 1..2 100644\n--- a/q.sql\n+++ b/q.sql\n@@ -1,2 +1,2 @@\n--- a/comment\n+++ b/heading\ndiff --git \"a/caf\u{e9}\" \"b/caf\u{e9}\"\n--- \"a/caf\u{e9}\"\n+++ \"b/caf\u{e9}\"\n@@ -1 +1 @@\n-x\n+y";
        assert_eq!(
            prefix_diff(diff, "sub"),
            "diff --git a/sub/q.sql b/sub/q.sql\nindex 1..2 100644\n--- a/sub/q.sql\n+++ b/sub/q.sql\n@@ -1,2 +1,2 @@\n--- a/comment\n+++ b/heading\ndiff --git \"a/sub/caf\u{e9}\" \"b/sub/caf\u{e9}\"\n--- \"a/sub/caf\u{e9}\"\n+++ \"b/sub/caf\u{e9}\"\n@@ -1 +1 @@\n-x\n+y"
        );
    }

    #[test]
    fn deleting_a_thread_drops_its_worktree_index() {
        let case = Case::new(LIMITS);
        case.write("a.txt", "a\n");
        case.baseline();
        let worktree = case._temp.path().join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(worktree.join("b.txt"), "b\n").unwrap();
        let other = ThreadId::new();
        let capture = case.store.capture_baseline(
            &case.project,
            worktree.to_str().unwrap(),
            &other,
            &RunId::new(),
        );
        assert_eq!(capture.error, None);
        let repo = case.data.join(case.project.as_str()).join("git");
        let indexes = || {
            let mut names = std::fs::read_dir(&repo)
                .unwrap()
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                .filter(|name| name.starts_with("index-"))
                .collect::<Vec<_>>();
            names.sort();
            names
        };
        assert_eq!(indexes().len(), 2, "one index per workspace");
        case.store
            .delete_thread(&case.project, &other, worktree.to_str())
            .unwrap();
        assert_eq!(indexes().len(), 1, "the project folder keeps its index");
        // The remaining thread still captures incrementally.
        case.write("a.txt", "a\nb\n");
        assert_eq!(Case::paths(&case.capture()), ["a.txt"]);
    }
}
