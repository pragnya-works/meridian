mod compaction;
mod elsewhere;
pub mod evidence;
mod expiry;
mod files;
mod history;
mod patches;
pub mod revert;
mod snapshot;
mod staging;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

use elsewhere::{Inside, Repository, Start, Surroundings, origin, real};
use evidence::Evidence;
use meridian_core::ids::{ProjectId, RunId, ThreadId};
use meridian_core::orchestration::CheckpointCapture;
use patches::{join_patches, prefix_diff};
use snapshot::changed_repositories;
use staging::{Base, LIMITS, Limits, fit_patch};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const GC: [&str; 5] = ["-c", "gc.autoDetach=false", "gc", "--auto", "--quiet"];
const UNUSED_INDEX: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub struct Turn<'a> {
    pub project_id: &'a ProjectId,
    pub workspace_root: &'a str,
    pub thread_id: &'a ThreadId,
    pub run_id: &'a RunId,
    pub evidence: &'a Evidence,
    pub managed_worktrees: Option<&'a Path>,
}

#[derive(Clone, Copy)]
enum Stage {
    Before,
    After { shared: bool, interrupted: bool },
}

struct Checkout<'a> {
    project_id: &'a ProjectId,
    stage: Stage,
    run_id: &'a RunId,
    reference: String,
    root: &'a str,
    since: Option<SystemTime>,
}

#[derive(Clone)]
pub struct CheckpointStore {
    root: PathBuf,
    project_locks: Arc<Mutex<HashMap<ProjectId, Arc<Mutex<()>>>>>,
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

    pub fn capture(&self, turn: &Turn<'_>) -> CheckpointCapture {
        let lock = self.project_lock(turn.project_id);
        let _guard = locked(&lock);
        if self.is_superseded(turn) {
            return CheckpointCapture {
                workspace: Some(turn.workspace_root.to_owned()),
                ..failed("a newer turn started before this one was recorded".to_owned())
            };
        }
        let start = self.take_baseline(turn.thread_id, turn.run_id);
        let mut inside = Vec::new();
        let since = start.as_ref().map(|start| start.at);
        let stage = Stage::After {
            shared: start.as_ref().is_some_and(|start| start.shared),
            interrupted: start.is_none(),
        };
        let own = self.capture_own(turn, since, stage, &mut inside);
        let mut capture = match (own, start.as_ref().and_then(|start| start.error.as_ref())) {
            (Ok(_), Some(error)) => failed(format!(
                "the files could not be recorded before this turn: {error}"
            )),
            (Ok(capture), None) => capture,
            (Err(error), _) => failed(error),
        };
        self.add_elsewhere(turn, start.as_ref(), stage, &inside, &mut capture);
        capture.workspace = Some(turn.workspace_root.to_owned());
        capture
    }

    pub fn capture_baseline(&self, turn: &Turn<'_>) -> CheckpointCapture {
        let lock = self.project_lock(turn.project_id);
        let _guard = locked(&lock);
        self.announce(turn);
        self.record_baseline(turn)
    }

    fn announce(&self, turn: &Turn<'_>) {
        let start = Start {
            at: SystemTime::now(),
            root: real(Path::new(turn.workspace_root)),
            error: None,
            recorded: HashMap::new(),
            skipped: HashSet::new(),
            shared: false,
        };
        locked(&self.starts).insert(turn.thread_id.clone(), (turn.run_id.clone(), start));
    }

    fn record_baseline(&self, turn: &Turn<'_>) -> CheckpointCapture {
        let mut inside = Vec::new();
        let capture = match self.capture_own(turn, None, Stage::Before, &mut inside) {
            Ok(capture) => capture,
            Err(error) => failed(error),
        };
        let (repositories, skipped) = self.surroundings(turn, &inside).to_record();
        let mut recorded = HashMap::new();
        for repository in repositories {
            let error = self
                .capture_repository(turn, &repository, None, Stage::Before)
                .err();
            if let Some(error) = &error {
                let folder = repository.path.display();
                tracing::warn!(%folder, %error, "failed to record a repository before a turn");
            }
            recorded.insert(repository.path, (repository.key, error));
        }
        if let Some((_, start)) = locked(&self.starts).get_mut(turn.thread_id) {
            start.error.clone_from(&capture.error);
            start.skipped = skipped;
            start.recorded = recorded;
        }
        capture
    }

    fn is_superseded(&self, turn: &Turn<'_>) -> bool {
        let starts = locked(&self.starts);
        let waiting = starts.get(turn.thread_id);
        waiting.is_some_and(|(run, _)| run != turn.run_id)
    }

    fn take_baseline(&self, thread_id: &ThreadId, run_id: &RunId) -> Option<Start> {
        let mut starts = locked(&self.starts);
        if &starts.get(thread_id)?.0 != run_id {
            return None;
        }
        let (_, mut start) = starts.remove(thread_id)?;
        for (_, other) in starts.values_mut() {
            if other.root.starts_with(&start.root) || start.root.starts_with(&other.root) {
                other.shared = true;
                start.shared = true;
            }
        }
        Some(start)
    }

    pub(crate) fn discard_baseline(
        &self,
        project_id: &ProjectId,
        thread_id: &ThreadId,
        run_id: &RunId,
    ) {
        let lock = self.project_lock(project_id);
        let _guard = locked(&lock);
        let mut starts = locked(&self.starts);
        if starts.get(thread_id).is_some_and(|(run, _)| run == run_id) {
            starts.remove(thread_id);
        }
    }

    fn surroundings<'a>(&self, turn: &Turn<'a>, inside: &[Inside]) -> Surroundings<'a> {
        Surroundings::new(
            Path::new(turn.workspace_root),
            turn.managed_worktrees,
            turn.evidence,
            inside,
        )
    }

    fn add_elsewhere(
        &self,
        turn: &Turn<'_>,
        start: Option<&Start>,
        stage: Stage,
        inside: &[Inside],
        capture: &mut CheckpointCapture,
    ) {
        let mut errors = Vec::from_iter(capture.error.take());
        let mut diffs = Vec::from_iter(capture.diff.take());
        for mut repository in self.surroundings(turn, inside).worked_in() {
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
                    Some((key, None)) => {
                        repository.key.clone_from(key);
                        true
                    }
                    None => false,
                },
                None => self.has_snapshot(turn, &repository),
            };
            let since = start.map(|start| start.at);
            if !recorded {
                if since.is_none_or(|since| origin(&repository.path, since).is_none()) {
                    continue;
                }
                if let Err(error) = self.forget_repository(turn, &repository) {
                    report(&error);
                    continue;
                }
            }
            match self.capture_repository(turn, &repository, since, stage) {
                Ok(other) => {
                    capture.repositories.extend(changed_repositories(
                        &folder,
                        &repository.key,
                        &other,
                    ));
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
        stage: Stage,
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
            stage,
        };
        self.capture_level(&checkout, workspace, "", 0, inside)
    }

    fn capture_repository(
        &self,
        turn: &Turn<'_>,
        repository: &Repository,
        since: Option<SystemTime>,
        stage: Stage,
    ) -> Result<CheckpointCapture, String> {
        let root = repository.path.to_string_lossy();
        let checkout = Checkout {
            project_id: turn.project_id,
            run_id: turn.run_id,
            reference: elsewhere_reference(turn.thread_id, &root),
            root: &root,
            since,
            stage,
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

    pub fn delete_thread(
        &self,
        project_id: &ProjectId,
        thread_id: &ThreadId,
        worktree_path: Option<&str>,
    ) -> Result<(), String> {
        let lock = self.project_lock(project_id);
        let _guard = locked(&lock);
        locked(&self.starts).remove(thread_id);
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
                        compaction::compact(&repo)
                    }
                });
            if let Err(error) = result {
                failures.push(format!("{}: {error}", repo.display()));
            }
        }
        self.tidy(project_id);
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }

    fn tidy(&self, project_id: &ProjectId) {
        let project = self.root.join(project_id.as_str());
        if let Ok(entries) = std::fs::read_dir(project.join("nested")) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_dir(entry.path());
            }
        }
        let _ = std::fs::remove_dir(project.join("nested"));
        let _ = std::fs::remove_dir(&project);
    }

    fn project_lock(&self, project_id: &ProjectId) -> Arc<Mutex<()>> {
        locked(&self.project_locks)
            .entry(project_id.clone())
            .or_default()
            .clone()
    }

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

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("checkpoint lock poisoned")
}

fn failed(error: String) -> CheckpointCapture {
    CheckpointCapture {
        error: Some(error),
        ..CheckpointCapture::default()
    }
}

fn own_reference(thread_id: &ThreadId) -> String {
    format!("refs/heads/thread-{}", thread_id.as_str())
}

fn elsewhere_reference(thread_id: &ThreadId, path: &str) -> String {
    format!("refs/elsewhere/{}/{}", thread_id.as_str(), stable_key(path))
}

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

fn index_path(repo: &Path, root: &str) -> PathBuf {
    repo.join(format!("index-{}", stable_key(root)))
}

fn stable_key(path: &str) -> String {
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
        format!(
            "{}/{}",
            prefix.trim_end_matches('/'),
            path.trim_matches('/')
        )
    }
}
