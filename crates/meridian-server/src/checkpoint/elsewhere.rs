//! Git repositories outside a thread's folder that its agent works in: the
//! project's other worktrees, and any repository the agent went to.

use super::evidence::Evidence;
use super::staging::{Base, Limits, is_file_at, stand_in_text};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

/// Repositories outside the folder one turn's start records. The ones the
/// thread worked in come first, then the most recently used.
const MAX_RECORDED: usize = 16;

/// A repository inside the thread's folder and its shadow repository's key.
pub(super) struct Inside {
    pub key: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Repository {
    pub path: PathBuf,
    /// Worktrees of one repository share a shadow repository, and with it
    /// every file they have in common.
    pub key: String,
}

/// What was recorded before a turn's agent could edit anything.
pub(super) struct Start {
    pub at: SystemTime,
    /// The thread's own folder.
    pub root: PathBuf,
    /// Why the thread's own folder could not be recorded.
    pub error: Option<String>,
    /// Repositories elsewhere, each with its shadow repository's key and why
    /// it could not be recorded.
    pub recorded: HashMap<PathBuf, (String, Option<String>)>,
    /// Repositories elsewhere past [`MAX_RECORDED`].
    pub skipped: HashSet<PathBuf>,
}

/// The thread's folder and what lies outside it.
pub(super) struct Surroundings<'a> {
    root: PathBuf,
    /// Where Meridian keeps other threads' worktrees.
    managed: Option<PathBuf>,
    evidence: &'a Evidence,
    worktrees: Vec<Worktree>,
}

struct Worktree {
    repository: Repository,
    /// The repository's main checkout. Commands name it for many reasons, so
    /// only work inside it counts.
    main: bool,
}

impl<'a> Surroundings<'a> {
    pub(super) fn new(
        root: &Path,
        managed: Option<&Path>,
        evidence: &'a Evidence,
        inside: &[Inside],
    ) -> Self {
        let mut surroundings = Self {
            root: real(root),
            managed: managed.map(real),
            evidence,
            worktrees: Vec::new(),
        };
        for owner in inside {
            for (index, path) in worktrees(&owner.path).into_iter().enumerate() {
                let path = real(&path);
                let known = surroundings
                    .worktrees
                    .iter()
                    .any(|worktree| worktree.repository.path == path);
                if !known && surroundings.is_elsewhere(&path) {
                    surroundings.worktrees.push(Worktree {
                        repository: Repository {
                            path,
                            key: owner.key.clone(),
                        },
                        main: index == 0,
                    });
                }
            }
        }
        surroundings
    }

    /// A checkout that is neither inside the folder, where it is recorded
    /// already, nor around it, nor around the home folder: a repository of
    /// dotfiles is not a project.
    fn is_elsewhere(&self, path: &Path) -> bool {
        let home = std::env::home_dir().map(|home| real(&home));
        path.join(".git").exists()
            && !path.starts_with(&self.root)
            && !self.root.starts_with(path)
            && !home.is_some_and(|home| home.starts_with(path))
    }

    /// The repositories the agent worked in, outermost first and without
    /// those inside another.
    pub(super) fn worked_in(&self) -> Vec<Repository> {
        let mut found = self
            .worktrees
            .iter()
            .filter(|worktree| {
                let path = &worktree.repository.path;
                self.evidence.worked_in(path)
                    || (!worktree.main && self.evidence.names(path, &self.root))
            })
            .map(|worktree| worktree.repository.clone())
            .collect::<Vec<_>>();
        for folder in self.evidence.folders() {
            if let Some(path) = checkout_of(folder)
                && self.is_elsewhere(&path)
                && !found.iter().any(|repository| repository.path == path)
            {
                // Reached through a link, a worktree is still that worktree.
                let known = self
                    .worktrees
                    .iter()
                    .find(|worktree| worktree.repository.path == path);
                found.push(match known {
                    Some(worktree) => worktree.repository.clone(),
                    None => Repository {
                        key: path.to_string_lossy().into_owned(),
                        path,
                    },
                });
            }
        }
        found.sort_by(|left, right| left.path.cmp(&right.path));
        let mut outermost: Vec<Repository> = Vec::new();
        for repository in found {
            if !outermost
                .iter()
                .any(|outer| repository.path.starts_with(&outer.path))
            {
                outermost.push(repository);
            }
        }
        outermost
    }

    /// What to record before a turn, and what there were too many of: where
    /// the thread worked before, and every worktree it could go to next.
    pub(super) fn to_record(&self) -> (Vec<Repository>, HashSet<PathBuf>) {
        let mut record = self.worked_in();
        let mut others = self
            .worktrees
            .iter()
            .map(|worktree| &worktree.repository)
            .filter(|repository| {
                // Another thread's worktree is that thread's to record.
                !self
                    .managed
                    .as_ref()
                    .is_some_and(|managed| repository.path.starts_with(managed))
                    && !record
                        .iter()
                        .any(|known| repository.path.starts_with(&known.path))
            })
            .cloned()
            .collect::<Vec<_>>();
        others.sort_by_cached_key(|repository| std::cmp::Reverse(last_used(&repository.path)));
        record.extend(others);
        let skipped = record.split_off(record.len().min(MAX_RECORDED));
        (
            record,
            skipped
                .into_iter()
                .map(|repository| repository.path)
                .collect(),
        )
    }
}

pub(super) fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

/// The checkout a folder is in, also when the folder is gone by now.
fn checkout_of(folder: &Path) -> Option<PathBuf> {
    let existing = folder.ancestors().find(|folder| folder.is_dir())?;
    real(existing)
        .ancestors()
        .find(|folder| folder.join(".git").exists())
        .map(Path::to_owned)
}

/// Every worktree of the repository at `owner`, the main checkout first.
fn worktrees(owner: &Path) -> Vec<PathBuf> {
    // Saves running Git for a repository that never had a second worktree.
    let git = owner.join(".git");
    if git.is_dir() && !git.join("worktrees").is_dir() {
        return Vec::new();
    }
    // `-z` needs Git 2.36; older Git still lists every ordinary name.
    let (listed, end) = match owner_git(owner, &["worktree", "list", "--porcelain", "-z"]) {
        Some(listed) => (listed, 0),
        None => (
            owner_git(owner, &["worktree", "list", "--porcelain"]).unwrap_or_default(),
            b'\n',
        ),
    };
    listed
        .split(|byte| *byte == end)
        .filter_map(|line| line.strip_prefix(b"worktree "))
        .map(|path| super::staging::path_from_bytes(path).into_owned())
        .collect()
}

/// When Git last wrote the checkout's index, as commits and switches do.
fn last_used(checkout: &Path) -> Option<SystemTime> {
    let git = checkout.join(".git");
    let folder = match std::fs::read_to_string(&git) {
        Ok(link) => checkout.join(link.strip_prefix("gitdir: ")?.trim()),
        Err(_) => git,
    };
    std::fs::metadata(folder.join("index"))
        .ok()?
        .modified()
        .ok()
}

/// Reads from the user's own repository, without taking its locks.
fn owner_git(checkout: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = Command::new("git");
    command
        .current_dir(checkout)
        .args(["-c", "core.fsmonitor=false"])
        // Git LFS may not be found here; its files then compare by content.
        .args(["-c", "filter.lfs.clean=", "-c", "filter.lfs.process="])
        .args(["-c", "filter.lfs.required=false"])
        .args(args);
    for key in crate::git::SCRUBBED_ENV {
        command.env_remove(key);
    }
    command.env("GIT_OPTIONAL_LOCKS", "0");
    let output = command.output().ok()?;
    output.status.success().then_some(output.stdout)
}

/// What a checkout that appeared during a turn held to begin with.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Origin {
    /// `git init`: nothing.
    Empty,
    /// `git worktree add` or `git clone`: this commit.
    Commit(String),
}

/// How `checkout` began, if that was after `since`. None for one that was
/// there before or was copied: what the turn did to it cannot be told.
pub(super) fn origin(checkout: &Path, since: SystemTime) -> Option<Origin> {
    let created = std::fs::symlink_metadata(checkout.join(".git")).ok()?;
    if created.created().ok()? < since {
        return None;
    }
    let path = owner_git(checkout, &["rev-parse", "--git-path", "logs/HEAD"])?;
    let path = String::from_utf8(path).ok()?;
    // Absent until the first commit, or when the user turned reflogs off.
    let Ok(log) = std::fs::read(checkout.join(path.trim_end_matches('\n'))) else {
        let unborn = owner_git(checkout, &["rev-parse", "--verify", "-q", "HEAD"]).is_none();
        return unborn.then_some(Origin::Empty);
    };
    let first = String::from_utf8_lossy(log.split(|byte| *byte == b'\n').next()?).into_owned();
    // `<old> <new> <name> <email> <seconds> <zone>\t<message>`
    let (head, message) = first.split_once('\t').unwrap_or((&first, ""));
    if message.starts_with("commit (initial)") {
        return Some(Origin::Empty);
    }
    let mut ids = head.split(' ');
    let (before, commit) = (ids.next()?, ids.next()?);
    let seconds = head.rsplit(' ').nth(1)?.parse::<u64>().ok()?;
    let at = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))?
        .checked_add(Duration::from_secs(1))?;
    (before.bytes().all(|byte| byte == b'0') && at >= since)
        .then(|| Origin::Commit(commit.to_owned()))
}

impl Base {
    /// Swaps each blob over the size limit for a stand-in, as a snapshot
    /// does with such a file on disk.
    fn within_limits(
        &self,
        mut files: Vec<(String, String, Vec<u8>)>,
        limits: Limits,
    ) -> Result<Vec<(String, String, Vec<u8>)>, String> {
        let ids = files
            .iter()
            .flat_map(|(_, id, _)| [id.as_bytes(), b"\n"].concat())
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(files);
        }
        // `<id> blob <size>`, in the order asked.
        let sizes = self.git_bytes(&["cat-file", "--batch-check"], Some(&ids), false)?;
        for ((_, id, _), line) in files.iter_mut().zip(sizes.split(|byte| *byte == b'\n')) {
            let size = String::from_utf8_lossy(line)
                .rsplit(' ')
                .next()
                .and_then(|size| size.parse::<u64>().ok())
                .ok_or_else(|| format!("cannot size a file in {}", self.workspace.display()))?;
            if size > limits.file_bytes {
                let text = stand_in_text(&format!("Over {} bytes", limits.file_bytes), size, None);
                let blob = self.git_bytes(
                    &["hash-object", "-w", "--stdin"],
                    Some(text.as_bytes()),
                    false,
                )?;
                *id = String::from_utf8_lossy(&blob).trim().to_owned();
            }
        }
        Ok(files)
    }

    /// The tree to compare `tree` with for a checkout that began at `commit`,
    /// and the base that can read it: the commit is in the user's repository.
    ///
    /// It is `tree` with what Git says changed since put back. Comparing with
    /// the commit itself would also report files a snapshot stores in its own
    /// way: those with line endings or filters applied, and large ones.
    pub(super) fn before_turn(
        &self,
        tree: &str,
        commit: &str,
        limits: Limits,
    ) -> Result<(String, Self), String> {
        let unreadable = || format!("cannot read where {} began", self.workspace.display());
        let read = |args: &[&str]| owner_git(&self.workspace, args).ok_or_else(unreadable);
        let objects = read(&["rev-parse", "--git-path", "objects"])?;
        let objects = super::staging::path_from_bytes(objects.trim_ascii_end()).into_owned();
        let base = Self {
            repo: self.repo.clone(),
            workspace: self.workspace.clone(),
            index: self.index.with_extension("before"),
            objects: Some(self.workspace.join(objects)),
        };
        let listed = read(&["ls-tree", "-r", "-z", "--name-only", "--full-tree", commit])?;
        let original = super::staging::records(&listed).collect::<HashSet<_>>();
        let changed = read(&[
            "diff",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules",
            commit,
            "--",
        ])?;
        base.discard_index();
        base.git(&["read-tree", tree], true)?;
        let current = base.git_bytes(&["ls-files", "-z", "--cached"], None, true)?;
        let current = super::staging::records(&current).collect::<BTreeSet<_>>();
        let mut added = Vec::new();
        for path in current.iter().filter(|path| !original.contains(*path)) {
            added.extend_from_slice(path);
            added.push(0);
        }
        base.remove_entries(&added)?;
        let mut originals = Vec::new();
        let mut records = super::staging::records(&changed);
        // `:<old mode> <new mode> <old id> <new id> <status> NUL <path> NUL`
        while let (Some(change), Some(path)) = (records.next(), records.next()) {
            let change = String::from_utf8_lossy(change);
            let mut fields = change.trim_start_matches(':').split(' ');
            let (Some(mode), Some(id)) = (fields.next(), fields.nth(1)) else {
                return Err(unreadable());
            };
            // Neither a submodule nor a file snapshots leave out. A folder in
            // a file's place means the file is gone.
            let gone = !is_file_at(&self.workspace, path);
            if mode != "160000" && original.contains(path) && (gone || current.contains(path)) {
                originals.push((mode.to_owned(), id.to_owned(), path.to_vec()));
            }
        }
        let mut put_back = Vec::new();
        for (mode, id, path) in base.within_limits(originals, limits)? {
            put_back.extend_from_slice(format!("{mode} {id}\t").as_bytes());
            put_back.extend_from_slice(&path);
            put_back.push(0);
        }
        base.git_bytes(
            &["update-index", "-z", "--index-info"],
            Some(&put_back),
            true,
        )?;
        let before = base.git_stdout(&["write-tree"], true);
        base.discard_index();
        Ok((before?, base))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{CheckpointStore, Turn};
    use super::*;
    use chrono::Utc;
    use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
    use meridian_core::ids::{ProjectId, RunId, ThreadId, TurnItemId};
    use meridian_core::orchestration::CheckpointCapture;
    use serde_json::{Value, json};

    fn git(cwd: &Path, args: &[&str]) {
        let mut command = Command::new("git");
        command
            .current_dir(cwd)
            .args(["-c", "user.name=Dev", "-c", "user.email=dev@example.com"])
            .args(args);
        for key in crate::git::SCRUBBED_ENV {
            command.env_remove(key);
        }
        let output = command.output().unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "git {args:?}: {error}");
    }

    fn write(folder: &Path, path: &str, text: &str) {
        let path = folder.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A project with one commit, beside room for other checkouts.
    struct Case {
        _temp: tempfile::TempDir,
        home: PathBuf,
        app: PathBuf,
        store: CheckpointStore,
        project: ProjectId,
        thread: ThreadId,
        items: Vec<TurnItem>,
    }

    impl Case {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let home = real(temp.path());
            let app = home.join("app");
            write(&app, "a.txt", "one\n");
            write(&app, "b.txt", "one\n");
            git(&app, &["init", "-q", "-b", "main"]);
            git(&app, &["add", "."]);
            git(&app, &["commit", "-qm", "start"]);
            Self {
                store: CheckpointStore::new(home.join("data")),
                _temp: temp,
                home,
                app,
                project: ProjectId::new(),
                thread: ThreadId::new(),
                items: Vec::new(),
            }
        }

        fn worktree(&self, name: &str) -> PathBuf {
            let path = self.home.join(name);
            let branch = path.file_name().unwrap().to_str().unwrap();
            git(
                &self.app,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    branch,
                    path.to_str().unwrap(),
                ],
            );
            path
        }

        fn take(
            &self,
            thread: &ThreadId,
            run: &RunId,
            evidence: &Evidence,
            after: bool,
        ) -> CheckpointCapture {
            let turn = Turn {
                project_id: &self.project,
                workspace_root: self.app.to_str().unwrap(),
                thread_id: thread,
                run_id: run,
                evidence,
                managed_worktrees: Some(&self.home.join("managed")),
            };
            if after {
                self.store.capture(&turn)
            } else {
                self.store.capture_baseline(&turn)
            }
        }

        fn before(&self, run: &RunId) {
            let evidence = Evidence::of_thread(&self.items, &self.app);
            let baseline = self.take(&self.thread, run, &evidence, false);
            assert_eq!(baseline.error, None);
        }

        fn ran(&mut self, run: &RunId, payload: Value) {
            self.items.push(TurnItem {
                id: TurnItemId::new(),
                thread_id: self.thread.clone(),
                run_id: Some(run.clone()),
                parent_item_id: None,
                ordinal: 1,
                kind: TurnItemKind::ToolCall,
                status: TurnItemStatus::Completed,
                title: None,
                text: None,
                payload: Some(payload),
                created_at: Utc::now(),
                updated_at: Utc::now(),
            });
        }

        fn worked(&mut self, run: &RunId, folder: &Path) {
            self.ran(
                run,
                json!({"kind": "execute", "rawInput": {"command": "make", "workdir": folder}}),
            );
        }

        fn after(&self, run: &RunId) -> CheckpointCapture {
            let evidence = Evidence::of_turn(&self.items, run, &self.app);
            self.take(&self.thread, run, &evidence, true)
        }

        /// The changed files, by their path from the temporary folder.
        fn paths(&self, capture: &CheckpointCapture) -> Vec<String> {
            let prefix = format!("{}/", self.home.display());
            capture
                .files
                .iter()
                .map(|file| {
                    file.path
                        .strip_prefix(&prefix)
                        .unwrap_or(&file.path)
                        .to_owned()
                })
                .collect()
        }
    }

    #[test]
    fn a_turns_work_in_another_worktree_is_recorded() {
        let mut case = Case::new();
        let fix = case.worktree("fix");
        // Unfinished work from before the turn is not the turn's.
        write(&fix, "a.txt", "earlier\n");
        let run = RunId::new();
        case.before(&run);
        write(&fix, "b.txt", "two\n");
        write(&fix, "src/new.rs", "fn new() {}\n");
        write(&case.app, "a.txt", "two\n");
        case.worked(&run, &fix.join("src"));
        let capture = case.after(&run);
        assert_eq!(capture.error, None);
        assert_eq!(
            case.paths(&capture),
            ["fix/b.txt", "fix/src/new.rs", "a.txt"]
        );
        assert_eq!(capture.folders, [fix.display().to_string()]);
        let diff = capture.diff.unwrap();
        assert!(
            diff.contains(&format!("+++ b/{}/b.txt", fix.display())),
            "{diff}"
        );
        assert!(diff.contains("+++ b/a.txt"), "{diff}");
    }

    #[test]
    fn another_agents_worktree_is_not_this_threads_work() {
        let mut case = Case::new();
        let (mine, theirs) = (case.worktree("mine"), case.worktree("theirs"));
        let run = RunId::new();
        case.before(&run);
        write(&mine, "a.txt", "mine\n");
        write(&theirs, "a.txt", "theirs\n");
        case.worked(&run, &mine);
        assert_eq!(case.paths(&case.after(&run)), ["mine/a.txt"]);
        // The next turn stays home while the other agent carries on.
        let run = RunId::new();
        case.before(&run);
        write(&mine, "a.txt", "someone else now\n");
        let app = case.app.clone();
        case.worked(&run, &app);
        assert!(case.after(&run).files.is_empty());
    }

    #[test]
    fn a_worktree_made_during_the_turn_starts_from_its_commit() {
        let mut case = Case::new();
        write(&case.app, ".gitattributes", "*.crlf text eol=crlf\n");
        write(&case.app, "windows.crlf", "one\n");
        write(&case.app, "kept.log", "tracked, though ignored\n");
        git(&case.app, &["add", "."]);
        write(&case.app, ".gitignore", "*.log\n");
        git(&case.app, &["add", "."]);
        git(&case.app, &["commit", "-qm", "more"]);
        let run = RunId::new();
        case.before(&run);
        let fix = case.worktree("fix");
        write(&fix, "a.txt", "committed\n");
        git(&fix, &["commit", "-qam", "The agent's commit"]);
        write(&fix, "new.txt", "uncommitted\n");
        std::fs::remove_file(fix.join("b.txt")).unwrap();
        // Named by the command that made it, not worked in by a stated folder.
        case.ran(
            &run,
            json!({"kind": "execute", "cwd": case.app, "command": "git worktree add ../fix"}),
        );
        let capture = case.after(&run);
        assert_eq!(capture.error, None);
        assert_eq!(
            case.paths(&capture),
            ["fix/a.txt", "fix/b.txt", "fix/new.txt"]
        );
        assert!(capture.diff.unwrap().contains("-one\n+committed"));

        // The next turn goes on from there.
        let run = RunId::new();
        case.before(&run);
        write(&fix, "new.txt", "again\n");
        case.worked(&run, &fix);
        assert_eq!(case.paths(&case.after(&run)), ["fix/new.txt"]);
    }

    #[test]
    fn a_worktree_made_inside_the_folder_lists_only_what_changed() {
        let case = Case::new();
        let run = RunId::new();
        case.before(&run);
        let inner = case.worktree("app/.worktrees/fix");
        write(&inner, "a.txt", "two\n");
        let capture = case.after(&run);
        assert_eq!(capture.error, None);
        assert_eq!(case.paths(&capture), [".worktrees/fix/a.txt"]);
    }

    #[test]
    fn a_separate_clone_or_new_repository_is_recorded_from_its_start() {
        let mut case = Case::new();
        let run = RunId::new();
        case.before(&run);
        let clone = case.home.join("clone");
        git(&case.home, &["clone", "-q", "app", "clone"]);
        write(&clone, "a.txt", "two\n");
        let fresh = case.home.join("fresh");
        write(&fresh, "main.rs", "fn main() {}\n");
        git(&fresh, &["init", "-q"]);
        git(&fresh, &["add", "."]);
        git(&fresh, &["commit", "-qm", "first"]);
        case.worked(&run, &clone);
        case.worked(&run, &fresh);
        let capture = case.after(&run);
        assert_eq!(capture.error, None);
        assert_eq!(case.paths(&capture), ["clone/a.txt", "fresh/main.rs"]);
    }

    #[test]
    fn an_unrelated_repository_is_recorded_from_the_second_turn_on() {
        let mut case = Case::new();
        let other = case.home.join("other");
        git(&case.home, &["clone", "-q", "app", "other"]);
        let run = RunId::new();
        case.before(&run);
        write(&other, "a.txt", "two\n");
        case.worked(&run, &other);
        // Its state before the turn is unknown: not covered, not guessed.
        let first = case.after(&run);
        assert!(first.files.is_empty() && first.folders.is_empty());
        assert_eq!(first.error, None);
        let run = RunId::new();
        case.before(&run);
        write(&other, "b.txt", "two\n");
        case.worked(&run, &other);
        assert_eq!(case.paths(&case.after(&run)), ["other/b.txt"]);
    }

    #[test]
    fn a_restart_during_the_turn_keeps_the_starting_point() {
        let mut case = Case::new();
        let fix = case.worktree("fix");
        let run = RunId::new();
        case.before(&run);
        write(&fix, "a.txt", "two\n");
        case.worked(&run, &fix);
        case.store = CheckpointStore::new(case.home.join("data"));
        assert_eq!(case.paths(&case.after(&run)), ["fix/a.txt"]);
    }

    #[test]
    fn a_worktree_that_cannot_be_recorded_leaves_the_rest() {
        let mut case = Case::new();
        let (good, bad) = (case.worktree("good"), case.worktree("bad"));
        let run = RunId::new();
        // Repositories too deep inside each other fail the snapshot.
        let mut deep = bad.clone();
        for level in 0..9 {
            deep = deep.join(format!("r{level}"));
            std::fs::create_dir(&deep).unwrap();
            git(&deep, &["init", "-q"]);
        }
        case.before(&run);
        write(&good, "a.txt", "two\n");
        write(&case.app, "a.txt", "two\n");
        case.worked(&run, &good);
        case.worked(&run, &bad);
        let capture = case.after(&run);
        let error = capture.error.clone().unwrap();
        assert!(
            error.contains("bad: ") && error.contains("depth"),
            "{error}"
        );
        assert_eq!(case.paths(&capture), ["good/a.txt", "a.txt"]);
        assert_eq!(capture.folders, [good.display().to_string()]);
    }

    #[test]
    fn a_removed_worktree_is_not_read_as_deleted_files() {
        let mut case = Case::new();
        let fix = case.worktree("fix");
        let run = RunId::new();
        case.before(&run);
        case.worked(&run, &fix);
        git(
            &case.app,
            &["worktree", "remove", "--force", fix.to_str().unwrap()],
        );
        let capture = case.after(&run);
        assert_eq!(capture.error, None);
        assert!(capture.files.is_empty() && capture.folders.is_empty());
        // Made again in a later turn, it starts over.
        let run = RunId::new();
        case.before(&run);
        git(
            &case.app,
            &["worktree", "add", "-q", fix.to_str().unwrap(), "fix"],
        );
        write(&fix, "b.txt", "two\n");
        case.worked(&run, &fix);
        assert_eq!(case.paths(&case.after(&run)), ["fix/b.txt"]);
    }

    #[test]
    fn only_so_many_worktrees_are_recorded_and_the_threads_own_come_first() {
        let mut case = Case::new();
        for index in 0..MAX_RECORDED {
            case.worktree(&format!("w{index:02}"));
        }
        let used = case.worktree("used");
        std::fs::create_dir(case.home.join("managed")).unwrap();
        let managed = real(&case.worktree("managed/other-thread"));
        // `used` was touched longest ago, yet the thread worked there.
        let earlier = RunId::new();
        case.worked(&earlier, &used);
        let evidence = Evidence::of_thread(&case.items, &case.app);
        let inside = [Inside {
            key: String::new(),
            path: case.app.clone(),
        }];
        let folder = case.home.join("managed");
        let around = Surroundings::new(&case.app, Some(&folder), &evidence, &inside);
        let (record, skipped) = around.to_record();
        assert_eq!(record.len(), MAX_RECORDED);
        assert_eq!(record[0].path, used);
        assert_eq!(skipped.len(), 1);
        assert!(!record.iter().any(|repository| repository.path == managed));
        assert!(!skipped.contains(&managed));

        // Working in the one left out is reported, never passed over.
        let left_out = skipped.into_iter().next().unwrap();
        let run = RunId::new();
        case.before(&run);
        case.worked(&run, &left_out);
        let error = case.after(&run).error.unwrap();
        assert!(error.contains("too many worktrees"), "{error}");
    }

    #[test]
    fn deleting_a_thread_removes_what_it_recorded_elsewhere() {
        let mut case = Case::new();
        let fix = case.worktree("fix");
        let run = RunId::new();
        case.before(&run);
        case.worked(&run, &fix);
        case.after(&run);
        let root = case.home.join("data").join(case.project.as_str());
        assert!(root.join("git").exists());
        case.store
            .delete_thread(&case.project, &case.thread, None)
            .unwrap();
        assert!(!root.exists(), "nothing refers to the snapshots any more");
    }

    #[cfg(unix)]
    #[test]
    fn the_snapshot_folder_is_private_even_when_only_another_repository_is_recorded() {
        use std::os::unix::fs::PermissionsExt;
        let mut case = Case::new();
        let fix = case.worktree("fix");
        let run = RunId::new();
        case.worked(&run, &fix);
        let evidence = Evidence::of_thread(&case.items, &case.app);
        let gone = case.home.join("gone");
        case.store.capture_baseline(&Turn {
            project_id: &case.project,
            workspace_root: gone.to_str().unwrap(),
            thread_id: &case.thread,
            run_id: &run,
            evidence: &evidence,
            managed_worktrees: None,
        });
        let data = std::fs::metadata(case.home.join("data")).unwrap();
        assert_eq!(data.permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn a_file_another_thread_saw_become_ignored_is_not_called_deleted() {
        let case = Case::new();
        write(&case.app, ".env", "KEY=secret\n");
        let run = RunId::new();
        case.before(&run);
        write(&case.app, ".gitignore", ".env\n");
        let other = ThreadId::new();
        case.take(&other, &RunId::new(), &Evidence::default(), false);
        let capture = case.after(&run);
        assert_eq!(case.paths(&capture), [".gitignore"]);
        assert!(!capture.diff.unwrap().contains("KEY=secret"));
    }

    #[cfg(unix)]
    #[test]
    fn a_worktree_reached_through_a_link_is_the_same_worktree() {
        let mut case = Case::new();
        let fix = case.worktree("fix");
        std::os::unix::fs::symlink(&fix, case.home.join("alias")).unwrap();
        let run = RunId::new();
        case.before(&run);
        write(&fix, "b.txt", "two\n");
        let alias = case.home.join("alias");
        case.worked(&run, &alias);
        assert_eq!(case.paths(&case.after(&run)), ["fix/b.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_worktree_with_a_line_break_in_its_name_is_found() {
        let mut case = Case::new();
        let odd = case.home.join("odd\nname");
        git(
            &case.app,
            &["worktree", "add", "-q", "-b", "odd", odd.to_str().unwrap()],
        );
        let run = RunId::new();
        case.before(&run);
        write(&odd, "b.txt", "two\n");
        case.worked(&run, &odd);
        assert_eq!(case.paths(&case.after(&run)), ["odd\nname/b.txt"]);
    }

    #[test]
    fn a_folder_that_replaces_a_file_in_a_new_worktree_reports_both() {
        let mut case = Case::new();
        let run = RunId::new();
        case.before(&run);
        let fix = case.worktree("fix");
        std::fs::remove_file(fix.join("a.txt")).unwrap();
        write(&fix, "a.txt/x", "inside\n");
        case.worked(&run, &fix);
        assert_eq!(case.paths(&case.after(&run)), ["fix/a.txt", "fix/a.txt/x"]);
    }

    #[test]
    fn a_large_file_in_a_new_worktree_is_never_shown_by_content() {
        let mut case = Case::new();
        case.store.limits.file_bytes = 64;
        let original = "original line\n".repeat(10);
        write(&case.app, "big.txt", &original);
        git(&case.app, &["add", "."]);
        git(&case.app, &["commit", "-qm", "big"]);
        let run = RunId::new();
        case.before(&run);
        let fix = case.worktree("fix");
        write(&fix, "big.txt", &format!("{original}more\n"));
        case.worked(&run, &fix);
        let capture = case.after(&run);
        assert_eq!(case.paths(&capture), ["fix/big.txt"]);
        let diff = capture.diff.unwrap();
        assert!(!diff.contains("original line"), "{diff}");
    }

    #[cfg(unix)]
    #[test]
    fn an_owners_ignore_rule_covers_names_with_line_breaks() {
        let case = Case::new();
        write(&case.app, ".git/info/exclude", "*.local\n");
        let run = RunId::new();
        case.before(&run);
        write(&case.app, "plain.local", "secret\n");
        write(&case.app, "line\nname.local", "secret\n");
        assert!(case.after(&run).files.is_empty());
    }

    /// A reflog is a file anyone can write, so its time may be any number.
    #[test]
    fn a_checkout_with_an_impossible_reflog_time_has_no_known_origin() {
        let case = Case::new();
        let since = SystemTime::UNIX_EPOCH;
        assert!(matches!(
            origin(&case.app, since),
            Some(Origin::Empty | Origin::Commit(_))
        ));
        let log = case.app.join(".git/logs/HEAD");
        let zero = "0".repeat(40);
        for seconds in [i64::MAX as u64, u64::MAX] {
            let line = format!("{zero} {zero} Dev <dev@example.com> {seconds} +0000\tclone: x\n");
            std::fs::write(&log, line).unwrap();
            assert_eq!(origin(&case.app, since), None, "{seconds}");
        }
    }
}
