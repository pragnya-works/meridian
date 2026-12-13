//! Durable git snapshots used to attribute each turn's filesystem changes.
//!
//! Checkpoints never use the project's own git index or refs. Each project gets
//! a hidden bare repository under Meridian's data directory and each thread gets
//! a ref inside it. A staging index per workspace is kept between captures. It
//! is only a cache: one that stops working is rebuilt from the workspace.
//!
//! A snapshot covers the thread's folder and the Git repositories elsewhere
//! that its agent worked in, each compared with how the turn found it.

use meridian_core::domain::CheckpointFile;
use meridian_core::ids::{ProjectId, RunId, ThreadId};
use meridian_core::orchestration::CheckpointCapture;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

mod elsewhere;
pub mod evidence;
mod staging;

use elsewhere::{Inside, Origin, Repository, Start, Surroundings, origin, real};
use evidence::Evidence;
use staging::{Base, LIMITS, Limits, UNTRACKED_FOLDERS, Unstaged, fit_patch};

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// Inline, so no detached process outlives the call; cheap until loose
/// objects pile up.
const GC: [&str; 5] = ["-c", "gc.autoDetach=false", "gc", "--auto", "--quiet"];
/// A staging index unused this long is dropped: it is rebuilt when needed,
/// and the worktree it was for is often gone.
const UNUSED_INDEX: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// One thread's turn, and where its agent worked outside the folder.
pub struct Turn<'a> {
    pub project_id: &'a ProjectId,
    pub workspace_root: &'a str,
    pub thread_id: &'a ThreadId,
    pub run_id: &'a RunId,
    pub evidence: &'a Evidence,
    /// The folder Meridian keeps threads' own worktrees in.
    pub managed_worktrees: Option<&'a Path>,
}

/// One checkout being captured, with the repositories inside it.
struct Checkout<'a> {
    project_id: &'a ProjectId,
    run_id: &'a RunId,
    reference: String,
    /// The checkout's path, which tells staging indexes apart.
    root: &'a str,
    /// When the turn began, for repositories it created.
    since: Option<SystemTime>,
    summarize: bool,
}

#[derive(Clone)]
pub struct CheckpointStore {
    root: PathBuf,
    project_locks: Arc<Mutex<HashMap<ProjectId, Arc<Mutex<()>>>>>,
    /// What was recorded before each running turn.
    starts: Arc<Mutex<HashMap<ThreadId, (RunId, Start)>>>,
    limits: Limits,
}

impl CheckpointStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            project_locks: Arc::default(),
            starts: Arc::default(),
            limits: LIMITS,
        }
    }

    /// Capture all non-ignored files in the workspace, and what the turn
    /// changed. Errors are returned in the capture so they become durable,
    /// visible checkpoint state rather than only a worker log line.
    pub fn capture(&self, turn: &Turn<'_>) -> CheckpointCapture {
        let lock = self.project_lock(turn.project_id);
        let _guard = lock.lock().expect("checkpoint lock poisoned");
        let start = self
            .starts
            .lock()
            .expect("checkpoint start map poisoned")
            .remove(turn.thread_id)
            .filter(|(run, _)| run == turn.run_id)
            .map(|(_, start)| start);
        let mut inside = Vec::new();
        let since = start.as_ref().map(|start| start.at);
        let own = self.capture_own(turn, since, true, &mut inside);
        let mut capture = match (own, start.as_ref().and_then(|start| start.error.as_ref())) {
            // The comparison reaches back past this turn, so it would blame
            // the turn for everything changed since an older snapshot.
            (Ok(_), Some(error)) => failed(format!(
                "the files could not be recorded before this turn: {error}"
            )),
            (Ok(capture), None) => capture,
            (Err(error), _) => failed(error),
        };
        self.add_elsewhere(turn, start.as_ref(), &inside, &mut capture);
        capture
    }

    /// Record the comparison point before the agent can edit. There is no
    /// user-facing patch to compute against the previous turn at this point.
    pub fn capture_baseline(&self, turn: &Turn<'_>) -> CheckpointCapture {
        let lock = self.project_lock(turn.project_id);
        let _guard = lock.lock().expect("checkpoint lock poisoned");
        let mut start = Start {
            at: SystemTime::now(),
            error: None,
            recorded: HashMap::new(),
            skipped: HashSet::new(),
        };
        let mut inside = Vec::new();
        let capture = match self.capture_own(turn, None, false, &mut inside) {
            Ok(capture) => capture,
            Err(error) => failed(error),
        };
        start.error.clone_from(&capture.error);
        let (repositories, skipped) = self.surroundings(turn, &inside).to_record();
        start.skipped = skipped;
        for repository in repositories {
            let error = self
                .capture_repository(turn, &repository, None, false)
                .err();
            if let Some(error) = &error {
                let folder = repository.path.display();
                tracing::warn!(%folder, %error, "failed to record a repository before a turn");
            }
            start
                .recorded
                .insert(repository.path, (repository.key, error));
        }
        self.starts
            .lock()
            .expect("checkpoint start map poisoned")
            .insert(turn.thread_id.clone(), (turn.run_id.clone(), start));
        capture
    }

    fn surroundings<'a>(&self, turn: &Turn<'a>, inside: &[Inside]) -> Surroundings<'a> {
        Surroundings::new(
            Path::new(turn.workspace_root),
            turn.managed_worktrees,
            turn.evidence,
            inside,
        )
    }

    /// Adds what the turn changed in repositories outside the folder, named
    /// by absolute path. One that cannot be told leaves the rest in place.
    fn add_elsewhere(
        &self,
        turn: &Turn<'_>,
        start: Option<&Start>,
        inside: &[Inside],
        capture: &mut CheckpointCapture,
    ) {
        let mut errors = Vec::from_iter(capture.error.take());
        let mut diffs = Vec::from_iter(capture.diff.take());
        for mut repository in self.surroundings(turn, inside).worked_in() {
            // Recorded as part of a repository around it.
            if let Some(outer) = start.and_then(|start| {
                let mut recorded = start.recorded.keys();
                recorded
                    .find(|outer| repository.path.starts_with(outer) && **outer != repository.path)
            }) {
                if capture.folders.contains(&outer.display().to_string()) {
                    continue;
                }
                repository.path.clone_from(outer);
            }
            let folder = repository.path.display().to_string();
            let mut report = |error: &str| errors.push(format!("{folder}: {error}"));
            let recorded = match start {
                Some(start) if start.skipped.contains(&repository.path) => {
                    report("this project has too many worktrees to record them all");
                    continue;
                }
                Some(start) => match start.recorded.get(&repository.path) {
                    Some((_, Some(error))) => {
                        report(error);
                        continue;
                    }
                    // Compare with what was recorded, under the same key.
                    Some((key, None)) => {
                        repository.key.clone_from(key);
                        true
                    }
                    None => false,
                },
                // Meridian restarted since; the snapshot itself is durable.
                None => self.has_snapshot(turn, &repository),
            };
            let since = start.map(|start| start.at);
            if !recorded {
                // There before the turn, but not known to matter: the list
                // says the agent worked there, and the next turn records it.
                if since.is_none_or(|since| origin(&repository.path, since).is_none()) {
                    continue;
                }
                // A snapshot of an earlier checkout at the same path.
                if let Err(error) = self.forget_repository(turn, &repository) {
                    report(&error);
                    continue;
                }
            }
            match self.capture_repository(turn, &repository, since, true) {
                Ok(other) => {
                    capture
                        .files
                        .extend(other.files.into_iter().map(|mut file| {
                            file.path = join_relative(&folder, &file.path);
                            file
                        }));
                    diffs.extend(other.diff.map(|diff| prefix_diff(&diff, &folder)));
                    capture.folders.push(folder);
                }
                Err(error) => report(&error),
            }
        }
        capture.error = (!errors.is_empty()).then(|| errors.join("; "));
        capture
            .files
            .sort_by(|left, right| left.path.cmp(&right.path));
        capture.diff = (!diffs.is_empty()).then(|| {
            let diff = join_patches(diffs);
            fit_patch(&diff, self.limits.diff_bytes)
        });
    }

    fn capture_own(
        &self,
        turn: &Turn<'_>,
        since: Option<SystemTime>,
        summarize: bool,
        inside: &mut Vec<Inside>,
    ) -> Result<CheckpointCapture, String> {
        let workspace = Path::new(turn.workspace_root);
        if !workspace.is_dir() {
            return Err(format!("workspace does not exist: {}", turn.workspace_root));
        }
        let checkout = Checkout {
            project_id: turn.project_id,
            run_id: turn.run_id,
            reference: own_reference(turn.thread_id),
            root: turn.workspace_root,
            since,
            summarize,
        };
        self.capture_level(&checkout, workspace, "", 0, inside)
    }

    fn capture_repository(
        &self,
        turn: &Turn<'_>,
        repository: &Repository,
        since: Option<SystemTime>,
        summarize: bool,
    ) -> Result<CheckpointCapture, String> {
        let root = repository.path.to_string_lossy();
        let checkout = Checkout {
            project_id: turn.project_id,
            run_id: turn.run_id,
            reference: elsewhere_reference(turn.thread_id, &root),
            root: &root,
            since,
            summarize,
        };
        let (path, key) = (&repository.path, repository.key.as_str());
        self.capture_level(&checkout, path, key, 0, &mut Vec::new())
    }

    fn has_snapshot(&self, turn: &Turn<'_>, repository: &Repository) -> bool {
        let reference = elsewhere_reference(turn.thread_id, &repository.path.to_string_lossy());
        let repo = self.repository(turn.project_id, &repository.key);
        repo.join("HEAD").exists()
            && Base::bare(&repo)
                .git(&["rev-parse", "--verify", "-q", &reference], false)
                .is_ok()
    }

    fn forget_repository(&self, turn: &Turn<'_>, repository: &Repository) -> Result<(), String> {
        let reference = elsewhere_reference(turn.thread_id, &repository.path.to_string_lossy());
        for repo in self.repositories(turn.project_id)? {
            Base::bare(&repo).git(&["update-ref", "-d", &reference], false)?;
        }
        Ok(())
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
        self.starts
            .lock()
            .expect("checkpoint start map poisoned")
            .remove(thread_id);
        let project = self.root.join(project_id.as_str());
        let mut failures = vec![];
        for repo in self.repositories(project_id)? {
            let base = Base::bare(&repo);
            if let Some(worktree) = worktree_path {
                let _ = std::fs::remove_file(index_path(&repo, worktree));
            }
            let result = base
                .git(&["update-ref", "-d", &own_reference(thread_id)], false)
                .and_then(|()| {
                    let elsewhere = format!("refs/elsewhere/{}/", thread_id.as_str());
                    let args = ["for-each-ref", "--format=%(refname)", elsewhere.as_str()];
                    for reference in base.git_stdout(&args, false)?.lines() {
                        base.git(&["update-ref", "-d", reference], false)?;
                    }
                    base.git_stdout(&["for-each-ref", "--count=1"], false)
                })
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

    /// The project's shadow repositories that exist.
    fn repositories(&self, project_id: &ProjectId) -> Result<Vec<PathBuf>, String> {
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
        repositories.retain(|repo| repo.join("HEAD").exists());
        Ok(repositories)
    }

    /// Capture one workspace. Independent nested Git repositories are captured
    /// recursively into their own shadow repositories and excluded from the
    /// parent index; otherwise Git would represent them as unusable gitlinks or
    /// fail with `unpopulated submodule` errors. `key` names the shadow
    /// repository, and `inside` collects each repository captured.
    fn capture_level(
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

        let nested = find_nested_repositories(workspace)?;
        let mut nested_files = Vec::new();
        let mut nested_diffs = Vec::new();
        let mut nested_state = Vec::new();
        let mut nested_changed = false;
        for nested_path in &nested {
            let nested_relative = &display_path(nested_path);
            let child_key = join_relative(key, nested_relative);
            let path = workspace.join(nested_path);
            let child = self.capture_level(checkout, &path, &child_key, depth + 1, inside)?;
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

        let repo = self.repository(checkout.project_id, key);
        if let Some(parent) = repo.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if !repo.join("HEAD").exists() {
            let mut init = Command::new("git");
            // Without the user's template, which may install hooks.
            init.args(["init", "--bare", "--template="]).arg(&repo);
            for key in crate::git::SCRUBBED_ENV {
                init.env_remove(key);
            }
            run(&mut init)?;
        }
        // Snapshots once rebuilt one shared index from scratch every time.
        let _ = std::fs::remove_file(repo.join("index"));
        let base = Base {
            index: index_path(&repo, checkout.root),
            repo: repo.clone(),
            workspace: workspace.to_owned(),
            objects: None,
        };
        base.isolate()?;
        let untracked_folders = !workspace.join(".git").exists();
        let write_tree = || {
            base.stage(&nested, untracked_folders, self.limits)?;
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
        let reference = &checkout.reference;
        let parent = base.git_optional_stdout(&["rev-parse", "--verify", reference], false)?;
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
            let mut message = format!("Meridian checkpoint {}", checkout.run_id.as_str());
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
            // As with the index: only a Git that was killed leaves this.
            let _ = std::fs::remove_file(repo.join(format!("{reference}.lock")));
            base.git(&["update-ref", reference, &commit], false)?;
            commit
        };
        if !checkout.summarize || unchanged {
            return Ok(CheckpointCapture {
                commit_id: Some(commit),
                parent_commit_id: parent,
                files: vec![],
                diff: None,
                error: None,
                folders: vec![],
            });
        }
        let (before, base) = match parent.as_deref() {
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
                &before,
                &commit,
            ],
            None,
            false,
        )?;
        let mut files = parse_numstat(&String::from_utf8_lossy(&stat_output));
        files.extend(nested_files);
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
                &before,
                &commit,
            ],
            self.limits.diff_bytes,
        )?;
        let diff = join_patches(std::iter::once(own_diff).chain(nested_diffs));
        let diff = fit_patch(&diff, self.limits.diff_bytes);
        if let Err(error) = base.git(&GC, false) {
            tracing::warn!(%error, "checkpoint repository maintenance failed");
        }
        drop_unused_indexes(&repo);
        Ok(CheckpointCapture {
            commit_id: Some(commit),
            parent_commit_id: parent,
            files,
            diff: Some(diff),
            error: None,
            folders: vec![],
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

fn failed(error: String) -> CheckpointCapture {
    CheckpointCapture {
        commit_id: None,
        parent_commit_id: None,
        files: vec![],
        diff: None,
        error: Some(error),
        folders: vec![],
    }
}

fn own_reference(thread_id: &ThreadId) -> String {
    format!("refs/heads/thread-{}", thread_id.as_str())
}

fn elsewhere_reference(thread_id: &ThreadId, path: &str) -> String {
    format!("refs/elsewhere/{}/{}", thread_id.as_str(), stable_key(path))
}

fn join_patches(patches: impl IntoIterator<Item = String>) -> String {
    patches
        .into_iter()
        .filter(|patch| !patch.trim().is_empty())
        .map(|patch| patch.trim_end_matches('\n').to_owned())
        .collect::<Vec<_>>()
        .join("\n")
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

/// Git stores objects readable by everyone, whatever the source file allowed,
/// so the folder above them keeps other users out.
fn private_folder(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// The staging index for the thread root `root` in one of the project's
/// shadow repositories. Each nested repository has its own shadow
/// repository, so the root alone tells their indexes apart.
fn index_path(repo: &Path, root: &str) -> PathBuf {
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
        // A leading slash stays: a repository elsewhere has an absolute path.
        format!(
            "{}/{}",
            prefix.trim_end_matches('/'),
            path.trim_matches('/')
        )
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

/// A relative path as shown to people and used in keys.
fn display_path(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn find_nested_repositories(workspace: &Path) -> Result<Vec<PathBuf>, String> {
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

    /// A turn whose agent stayed in its folder.
    fn turn<'a>(
        project_id: &'a ProjectId,
        workspace_root: &'a str,
        thread_id: &'a ThreadId,
        run_id: &'a RunId,
    ) -> Turn<'a> {
        static NOWHERE: std::sync::LazyLock<Evidence> = std::sync::LazyLock::new(Evidence::default);
        Turn {
            project_id,
            workspace_root,
            thread_id,
            run_id,
            evidence: &NOWHERE,
            managed_worktrees: None,
        }
    }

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
        let first = store.capture(&turn(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        ));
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
        let second = store.capture(&turn(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        ));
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
        let first = store.capture_baseline(&turn(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        ));
        assert_eq!(first.error, None);
        assert!(first.commit_id.is_some());
        assert!(first.files.is_empty());
        assert!(first.diff.is_none());

        std::fs::write(nested.join("lib.rs"), "one\ntwo\n").unwrap();
        let second = store.capture(&turn(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        ));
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
        let first = store.capture(&turn(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        ));
        let second = store.capture(&turn(
            &project,
            workspace.to_str().unwrap(),
            &thread,
            &RunId::new(),
        ));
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
        /// The turn the last baseline opened.
        run: std::cell::RefCell<RunId>,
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
                run: std::cell::RefCell::new(RunId::new()),
            }
        }

        fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
            let path = self.workspace.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }

        fn baseline(&self) -> CheckpointCapture {
            *self.run.borrow_mut() = RunId::new();
            let capture = self.store.capture_baseline(&turn(
                &self.project,
                self.workspace.to_str().unwrap(),
                &self.thread,
                &self.run.borrow(),
            ));
            assert_eq!(capture.error, None);
            capture
        }

        fn capture(&self) -> CheckpointCapture {
            self.store.capture(&turn(
                &self.project,
                self.workspace.to_str().unwrap(),
                &self.thread,
                &self.run.borrow(),
            ))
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
        let capture = case.store.capture_baseline(&turn(
            &case.project,
            worktree.to_str().unwrap(),
            &other,
            &RunId::new(),
        ));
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

    fn config(case: &Case, key: &str, value: &str) {
        let repo = case.data.join(case.project.as_str()).join("git");
        git_in(&repo, &["config", key, value]);
    }

    fn staging_index(case: &Case) -> PathBuf {
        index_path(
            &case.data.join(case.project.as_str()).join("git"),
            case.workspace.to_str().unwrap(),
        )
    }

    #[test]
    fn a_broken_staging_index_is_rebuilt() {
        let case = Case::new(LIMITS);
        case.write("a.txt", "one\n");
        case.baseline();
        // Left by a Git killed midway, such as when the app quits.
        let mut lock = staging_index(&case).into_os_string();
        lock.push(".lock");
        std::fs::write(&lock, "").unwrap();
        case.write("a.txt", "two\n");
        let locked = case.capture();
        assert_eq!(locked.error, None);
        assert_eq!(Case::paths(&locked), ["a.txt"]);

        std::fs::write(staging_index(&case), "damaged").unwrap();
        case.write("a.txt", "three\n");
        let damaged = case.capture();
        assert_eq!(damaged.error, None);
        assert_eq!(Case::paths(&damaged), ["a.txt"]);
    }

    #[test]
    fn deleting_a_thread_does_not_break_the_folders_other_threads() {
        let case = Case::new(LIMITS);
        let write_old = |name: &str, text: &str| {
            case.write(name, text);
            // Old enough that Git trusts the index instead of reading again.
            std::fs::File::options()
                .write(true)
                .open(case.workspace.join(name))
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
                .unwrap();
        };
        write_old("a.txt", "one\n");
        case.baseline();
        write_old("only-in-the-deleted-thread.txt", "two\n");
        let other = ThreadId::new();
        let workspace = case.workspace.to_str().unwrap();
        let capture = case
            .store
            .capture(&turn(&case.project, workspace, &other, &RunId::new()));
        assert_eq!(capture.error, None);
        case.store
            .delete_thread(&case.project, &other, None)
            .unwrap();
        // What Git's own collection does to unreachable objects in time.
        let repo = case.data.join(case.project.as_str()).join("git");
        git_in(&repo, &["gc", "--quiet", "--prune=now"]);
        case.write("a.txt", "three\n");
        let capture = case.capture();
        assert_eq!(capture.error, None);
        assert_eq!(
            Case::paths(&capture),
            ["a.txt", "only-in-the-deleted-thread.txt"]
        );
    }

    #[test]
    fn a_file_ignored_later_leaves_the_snapshot_and_is_not_called_deleted() {
        let case = Case::new(LIMITS);
        case.write("a.txt", "one\n");
        case.write(".env", "KEY=old\n");
        case.write("cache/deep/file", "x\n");
        case.write("gone.log", "x\n");
        case.baseline();
        case.write(".gitignore", ".env\ncache/\n*.log\n");
        case.write(".env", "KEY=new-secret\n");
        std::fs::remove_file(case.workspace.join("gone.log")).unwrap();
        let capture = case.capture();
        assert_eq!(capture.error, None);
        assert_eq!(Case::paths(&capture), [".gitignore", "gone.log"]);
        assert!(!capture.diff.as_deref().unwrap().contains("KEY="));
        case.write(".env", "KEY=newer\n");
        assert!(case.capture().files.is_empty());
    }

    #[test]
    fn rules_outside_the_workspaces_gitignore_files_apply() {
        let temp = tempdir().unwrap();
        let outer = temp.path().join("outer");
        let mut case = Case::new(LIMITS);
        case.workspace = outer.join("app");
        std::fs::create_dir_all(&case.workspace).unwrap();
        git_in(&outer, &["init", "-q"]);
        std::fs::write(outer.join(".gitignore"), "/app/top*\n").unwrap();
        std::fs::create_dir_all(outer.join(".git/info")).unwrap();
        std::fs::write(outer.join(".git/info/exclude"), "private\n").unwrap();
        case.baseline();
        case.write("top [1] secret", "x\n");
        case.write("private", "x\n");
        case.write("seen.txt", "x\n");
        let capture = case.capture();
        assert_eq!(capture.error, None);
        assert_eq!(Case::paths(&capture), ["seen.txt"]);

        // A repository that ignores the whole folder, as one of dotfiles in
        // the home folder does, says nothing about the files in it.
        std::fs::write(outer.join(".gitignore"), "*\n").unwrap();
        case.write("more.txt", "x\n");
        assert!(Case::paths(&case.capture()).contains(&"more.txt"));
    }

    #[test]
    fn the_users_git_setup_does_not_change_or_break_a_snapshot() {
        let case = Case::new(LIMITS);
        case.write(".gitattributes", "*.bin filter=lfs\n*.txt text\n");
        case.baseline();
        config(&case, "filter.lfs.process", "meridian-no-such-filter");
        config(&case, "filter.lfs.clean", "meridian-no-such-filter");
        config(&case, "filter.lfs.required", "true");
        config(&case, "core.autocrlf", "input");
        config(&case, "core.safecrlf", "true");
        config(&case, "diff.noprefix", "true");
        config(&case, "diff.renames", "copies");
        case.write("model.bin", "weights\n");
        case.write("windows.txt", "line\r\n");
        let capture = case.capture();
        assert_eq!(capture.error, None);
        assert_eq!(Case::paths(&capture), ["model.bin", "windows.txt"]);
        let diff = capture.diff.as_deref().unwrap();
        assert!(diff.contains("+++ b/model.bin"), "{diff}");
        assert!(diff.contains("+weights"), "{diff}");
    }

    #[test]
    fn a_renamed_file_is_listed_even_when_its_lines_are_cut() {
        let case = Case::new(Limits {
            diff_bytes: 1024,
            ..LIMITS
        });
        let body = (0..100).map(|n| format!("line {n}\n")).collect::<String>();
        case.write("z-old.txt", &body);
        case.baseline();
        std::fs::remove_file(case.workspace.join("z-old.txt")).unwrap();
        case.write("z-new.txt", format!("{body}edited\n"));
        case.write("a.txt", "filler\n".repeat(1000));
        let capture = case.capture();
        assert_eq!(Case::paths(&capture), ["a.txt", "z-new.txt", "z-old.txt"]);
        let diff = capture.diff.as_deref().unwrap();
        assert!(diff.len() <= 1024);
        // Whichever file the patch ends in, it ends on one of its whole lines.
        let last = diff.lines().last().unwrap();
        assert!(
            diff.ends_with('\n') || ["+filler", "+edited", "-line 99"].contains(&last),
            "cut on a whole line: {last:?}"
        );
    }

    #[test]
    fn a_large_file_is_found_under_any_name_and_in_place_of_a_folder() {
        let case = Case::new(Limits {
            file_bytes: 64,
            ..LIMITS
        });
        case.write("was-a-folder/x", "x\n");
        case.baseline();
        std::fs::remove_dir_all(case.workspace.join("was-a-folder")).unwrap();
        let large = "c".repeat(65);
        for name in [" leading space", " ", "was-a-folder", "comma,name"] {
            case.write(name, &large);
        }
        let capture = case.capture();
        assert_eq!(capture.error, None);
        assert_eq!(
            Case::paths(&capture),
            [
                " ",
                " leading space",
                "comma,name",
                "was-a-folder",
                "was-a-folder/x"
            ]
        );
        assert!(!capture.diff.as_deref().unwrap().contains(&large));
    }

    // APFS refuses such names, so only Linux can hold the file.
    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_are_not_text_are_handled_by_their_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let name = |bytes: &'static [u8]| std::ffi::OsStr::from_bytes(bytes);
        let case = Case::new(Limits {
            file_bytes: 64,
            ..LIMITS
        });
        case.baseline();
        let large = "c".repeat(65);
        std::fs::write(case.workspace.join(name(b"big\xff")), &large).unwrap();
        let nested = case.workspace.join(name(b"repo\xff"));
        std::fs::create_dir(&nested).unwrap();
        git_in(&nested, &["init", "-q"]);
        std::fs::write(nested.join("lib.rs"), "x\n").unwrap();
        let capture = case.capture();
        assert_eq!(capture.error, None);
        assert_eq!(capture.files.len(), 2);
        assert!(!capture.diff.as_deref().unwrap().contains(&large));
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_files_and_folders_do_not_fail_the_snapshot() {
        use std::os::unix::fs::PermissionsExt;
        let case = Case::new(LIMITS);
        case.baseline();
        case.write("ok.txt", "x\n");
        case.write("locked.txt", "x\n");
        case.write("locked/inside.txt", "x\n");
        let mode = |name: &str, mode| {
            let path = case.workspace.join(name);
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode("locked.txt", 0);
        mode("locked", 0);
        let capture = case.capture();
        mode("locked", 0o755);
        assert_eq!(capture.error, None);
        let paths = Case::paths(&capture);
        assert!(paths.contains(&"ok.txt") && paths.contains(&"locked.txt"));
    }

    #[cfg(unix)]
    #[test]
    fn other_users_cannot_enter_the_snapshot_folder() {
        use std::os::unix::fs::PermissionsExt;
        let case = Case::new(LIMITS);
        std::fs::create_dir_all(&case.data).unwrap();
        std::fs::set_permissions(&case.data, std::fs::Permissions::from_mode(0o755)).unwrap();
        case.baseline();
        let mode = std::fs::metadata(&case.data).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn a_turn_without_a_starting_point_is_not_blamed_for_older_changes() {
        let case = Case::new(Limits {
            changes: 1,
            ..LIMITS
        });
        case.write("a.txt", "one\n");
        case.baseline();
        // The user changes two files between turns: too many to record.
        case.write("a.txt", "two\n");
        case.write("b.txt", "two\n");
        let run = RunId::new();
        let workspace = case.workspace.to_str().unwrap();
        let before =
            case.store
                .capture_baseline(&turn(&case.project, workspace, &case.thread, &run));
        assert!(before.error.is_some());
        std::fs::remove_file(case.workspace.join("b.txt")).unwrap();
        let after = case
            .store
            .capture(&turn(&case.project, workspace, &case.thread, &run));
        assert!(after.error.as_deref().unwrap().contains("before this turn"));
        assert!(after.files.is_empty());
        // The next turn starts from a recorded point again.
        case.baseline();
        case.write("a.txt", "three\n");
        assert_eq!(Case::paths(&case.capture()), ["a.txt"]);
    }

    #[test]
    fn one_huge_file_does_not_take_the_lines_of_the_files_after_it() {
        let case = Case::new(Limits {
            diff_bytes: 4096,
            ..LIMITS
        });
        case.baseline();
        // Sorted before the others: a minified bundle, and a long ordinary file.
        case.write("a-bundle.js", "y".repeat(100_000));
        case.write("b-long.txt", "line\n".repeat(5000));
        case.write("c.rs", "fn c() {}\n");
        case.write("sub/d.rs", "fn d() {}\n");
        let capture = case.capture();
        assert_eq!(capture.files.len(), 4);
        let diff = capture.diff.as_deref().unwrap();
        assert!(diff.len() <= 4096, "{}", diff.len());
        assert!(diff.contains("+fn c() {}"), "{diff}");
        assert!(diff.contains("+fn d() {}"), "{diff}");
        // What room is left still shows the start of a file too large for it.
        assert!(diff.contains("a-bundle.js"), "{diff}");
    }
}
