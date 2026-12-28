use super::super::{Files, managed_path, prepare, remove};
use super::{Source, git, pin, refuse, release};
use meridian_core::ids::ThreadId;
use snapshot::files;
use std::fs;
use std::path::{Path, PathBuf};

mod databases;
mod edges;
mod random;
mod snapshot;
mod waiting;

struct Stage {
    _directory: tempfile::TempDir,
    repo: PathBuf,
    roots: PathBuf,
}

impl Stage {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let stage = Self {
            repo: repository(&directory.path().join("repo")),
            roots: directory.path().join("worktrees"),
            _directory: directory,
        };
        fs::create_dir(&stage.roots).unwrap();
        stage
    }

    fn pin(&self, source: &ThreadId, folder: Option<&Path>, fork: &ThreadId) -> Result<(), String> {
        let source = Source {
            thread_id: source.clone(),
            folder: folder.map(Path::to_owned),
        };
        pin(&self.repo, &self.roots, &source, fork)
    }

    fn prepare(&self, thread: &ThreadId, files: Files) -> Result<PathBuf, String> {
        let repo = self.repo.to_str().unwrap();
        Ok(prepare(repo, thread, &self.roots, files)?.path)
    }

    fn start(&self, fork: &ThreadId) -> Result<PathBuf, String> {
        let path = self.prepare(fork, Files::Pinned)?;
        release(&self.roots, fork).unwrap();
        Ok(path)
    }

    fn branch(&self, source: &ThreadId, folder: Option<&Path>) -> (ThreadId, PathBuf) {
        let fork = ThreadId::new();
        self.pin(source, folder, &fork).unwrap();
        let path = self.start(&fork).unwrap();
        (fork, path)
    }

    fn original(&self) -> (ThreadId, PathBuf) {
        let thread = ThreadId::new();
        let path = self.prepare(&thread, Files::Committed).unwrap();
        (thread, path)
    }

    fn assert_no_records(&self) {
        let records = run(&self.repo, &["for-each-ref", "refs/meridian/"]);
        assert_eq!(records, "");
        let scratch = fs::read_dir(&self.roots).unwrap().flatten();
        let mut names = scratch.map(|entry| entry.file_name().into_string().unwrap());
        assert!(names.all(|name| name.starts_with("thr_") && !name.ends_with(".carry")));
    }
}

fn run(cwd: &Path, args: &[&str]) -> String {
    git(cwd, args).unwrap_or_else(|error| panic!("git {args:?}: {error}"))
}

fn repository(path: &Path) -> PathBuf {
    fs::create_dir(path).unwrap();
    run(path, &["init", "-q"]);
    run(path, &["config", "user.email", "test@example.com"]);
    run(path, &["config", "user.name", "Test"]);
    for (name, text) in [
        ("edited.txt", "old"),
        ("deleted.txt", "gone"),
        ("same.txt", "same"),
        (".gitignore", "secret.env\n"),
    ] {
        fs::write(path.join(name), text).unwrap();
    }
    run(path, &["add", "--all"]);
    run(path, &["commit", "-qm", "base"]);
    path.to_owned()
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn objects(repository: &Path) -> String {
    let args = ["cat-file", "--batch-all-objects", "--batch-check"];
    run(repository, &args)
}

fn commit_all(repository: &Path, message: &str) {
    run(repository, &["add", "--all"]);
    run(repository, &["commit", "-qm", message]);
}

fn change(folder: &Path) {
    fs::write(folder.join("committed.txt"), "committed").unwrap();
    run(folder, &["add", "committed.txt"]);
    run(folder, &["commit", "-qm", "work"]);
    fs::write(folder.join("edited.txt"), "new").unwrap();
    fs::remove_file(folder.join("deleted.txt")).unwrap();
    fs::create_dir(folder.join("deep folder")).unwrap();
    fs::write(folder.join("deep folder/über.txt"), "untracked").unwrap();
    fs::write(folder.join("staged.txt"), "staged").unwrap();
    run(folder, &["add", "staged.txt"]);
    fs::write(folder.join("secret.env"), "token").unwrap();
}

fn assert_changed(folder: &Path) {
    let read = |name: &str| fs::read_to_string(folder.join(name)).ok();
    assert_eq!(read("committed.txt").as_deref(), Some("committed"));
    assert_eq!(read("edited.txt").as_deref(), Some("new"));
    assert_eq!(read("deleted.txt"), None);
    assert_eq!(read("deep folder/über.txt").as_deref(), Some("untracked"));
    assert_eq!(read("staged.txt").as_deref(), Some("staged"));
    assert_eq!(read("same.txt").as_deref(), Some("same"));
}

#[test]
fn a_fork_starts_from_the_files_the_original_had_when_it_was_made() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    change(&folder);
    let status = ["status", "--porcelain=v2", "--untracked-files=all"];
    let before = run(&folder, &status);
    let fork_id = ThreadId::new();
    stage.pin(&thread_id, Some(&folder), &fork_id).unwrap();
    assert_eq!(run(&folder, &status), before, "the original is untouched");

    fs::write(folder.join("edited.txt"), "changed after branching").unwrap();
    let fork = stage.start(&fork_id).unwrap();
    assert_changed(&fork);
    assert!(!fork.join("secret.env").exists(), "ignored files stay put");
    let head = |folder: &Path| run(folder, &["rev-parse", "HEAD"]);
    assert_eq!(
        head(&fork),
        head(&folder),
        "no commit the user did not make"
    );
    let branch = run(&fork, &["branch", "--show-current"]);
    assert_eq!(branch.trim(), format!("meridian/{fork_id}"));
    stage.assert_no_records();

    fs::write(fork.join("edited.txt"), "only in the fork").unwrap();
    let again = stage.prepare(&fork_id, Files::Pinned).unwrap();
    let kept = fs::read_to_string(again.join("edited.txt")).unwrap();
    assert_eq!(
        kept, "only in the fork",
        "a prepared worktree is left alone"
    );
}

#[test]
fn a_fork_keeps_its_files_after_the_original_and_its_branches_are_gone() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    change(&folder);
    let waiting = ThreadId::new();
    stage.pin(&thread_id, Some(&folder), &waiting).unwrap();
    let grandchild = ThreadId::new();
    stage.pin(&waiting, None, &grandchild).unwrap();
    remove(&folder).unwrap();
    release(&stage.roots, &waiting).unwrap();
    assert_changed(&stage.start(&grandchild).unwrap());
    stage.assert_no_records();
}

#[test]
fn a_fork_of_a_thread_in_the_project_folder_takes_its_changes_along() {
    let stage = Stage::new();
    change(&stage.repo);
    let folder = stage.repo.join("deep folder");
    for folder in [Some(folder), None] {
        let (_, fork) = stage.branch(&ThreadId::new(), folder.as_deref());
        assert_changed(&fork);
    }
    let late = ThreadId::new();
    assert_changed(&stage.prepare(&late, Files::Project).unwrap());
    release(&stage.roots, &late).unwrap();
    stage.assert_no_records();
}

#[test]
fn a_fork_of_unchanged_files_starts_clean() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    let (_, fork) = stage.branch(&thread_id, Some(&folder));
    assert_eq!(run(&fork, &["status", "--porcelain"]), "");
    stage.assert_no_records();
}

#[test]
fn a_commit_made_in_the_original_while_copying_is_not_lost() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    let fork_id = ThreadId::new();
    fs::write(folder.join("edited.txt"), "new").unwrap();
    stage.pin(&thread_id, Some(&folder), &fork_id).unwrap();
    fs::write(folder.join("edited.txt"), "newer").unwrap();
    run(&folder, &["commit", "-qam", "later"]);
    let fork = stage.start(&fork_id).unwrap();
    assert_eq!(fs::read_to_string(fork.join("edited.txt")).unwrap(), "new");
}

#[test]
fn a_change_the_index_cannot_tell_by_its_times_is_still_copied() {
    let stage = Stage::new();
    run(&stage.repo, &["config", "core.trustctime", "false"]);
    run(&stage.repo, &["config", "core.checkStat", "minimal"]);
    let file = stage.repo.join("edited.txt");
    let index = stage.repo.join(".git/index");
    let written = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
    let stamp = |path: &Path| {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(written).unwrap();
    };
    stamp(&file);
    run(&stage.repo, &["update-index", "--refresh"]);
    fs::write(&file, "new").unwrap();
    stamp(&file);
    stamp(&index);
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    assert_eq!(fs::read_to_string(fork.join("edited.txt")).unwrap(), "new");
}

#[test]
fn repositories_inside_the_original_are_copied_with_their_files() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    let inner = repository(&folder.join("vendor"));
    fs::write(inner.join("edited.txt"), "unsaved inside").unwrap();
    fs::write(inner.join("secret.env"), "token").unwrap();
    let deeper = repository(&inner.join("deeper"));
    fs::write(deeper.join("own.txt"), "deeper still").unwrap();
    let unborn = folder.join("unborn");
    fs::create_dir(&unborn).unwrap();
    run(&unborn, &["init", "-q"]);
    fs::write(unborn.join("draft.txt"), "no commit yet").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("same.txt", inner.join("link")).unwrap();

    let waiting = ThreadId::new();
    stage.pin(&thread_id, Some(&folder), &waiting).unwrap();
    let grandchild = ThreadId::new();
    stage.pin(&waiting, None, &grandchild).unwrap();
    remove(&folder).unwrap();
    for fork_id in [waiting, grandchild] {
        let fork = stage.start(&fork_id).unwrap();
        let read = |path: &str| fs::read_to_string(fork.join(path)).ok();
        assert_eq!(read("vendor/edited.txt").as_deref(), Some("unsaved inside"));
        assert_eq!(
            read("vendor/deeper/own.txt").as_deref(),
            Some("deeper still")
        );
        assert_eq!(read("unborn/draft.txt").as_deref(), Some("no commit yet"));
        assert_eq!(read("vendor/secret.env"), None);
        #[cfg(unix)]
        assert!(
            fs::symlink_metadata(fork.join("vendor/link"))
                .unwrap()
                .is_symlink()
        );
        let log = run(&fork.join("vendor"), &["log", "--format=%s"]);
        assert_eq!(log.trim(), "base", "it is still a repository of its own");
    }
    stage.assert_no_records();
}

#[test]
fn a_copy_cut_short_is_finished_the_next_time() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    change(&folder);
    for keep_worktree in [true, false] {
        let fork_id = ThreadId::new();
        stage.pin(&thread_id, Some(&folder), &fork_id).unwrap();
        let path = managed_path(&stage.roots, &fork_id);
        let branch = format!("meridian/{fork_id}");
        let start = format!("refs/meridian/carry/{fork_id}^");
        let at = path.to_str().unwrap();
        run(&stage.repo, &["worktree", "add", "-b", &branch, at, &start]);
        if !keep_worktree {
            remove(&path).unwrap();
        }
        assert_changed(&stage.start(&fork_id).unwrap());
    }
    stage.assert_no_records();
}

#[test]
fn a_copy_finished_later_replaces_whatever_stands_in_its_place() {
    let stage = Stage::new();
    let inner = repository(&stage.repo.join("vendor"));
    fs::create_dir(inner.join("folder")).unwrap();
    fs::write(inner.join("folder/file"), "inside").unwrap();
    let fork_id = ThreadId::new();
    stage.pin(&ThreadId::new(), None, &fork_id).unwrap();
    let path = managed_path(&stage.roots, &fork_id);
    let branch = format!("meridian/{fork_id}");
    let at = path.to_str().unwrap();
    run(&stage.repo, &["worktree", "add", "-b", &branch, at, "HEAD"]);
    fs::create_dir_all(path.join("vendor/edited.txt/in the way")).unwrap();
    fs::write(path.join("vendor/folder"), "in the way").unwrap();
    let fork = stage.start(&fork_id).unwrap();
    assert_eq!(files(&fork), files(&stage.repo));
}

#[test]
fn a_fork_of_a_thread_whose_worktree_is_gone_starts_from_what_it_committed() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    change(&folder);
    remove(&folder).unwrap();
    let (_, fork) = stage.branch(&thread_id, Some(&folder));
    let read = |name: &str| fs::read_to_string(fork.join(name)).ok();
    assert_eq!(read("committed.txt").as_deref(), Some("committed"));
    assert_eq!(read("edited.txt").as_deref(), Some("old"));
    assert_eq!(read("deleted.txt").as_deref(), Some("gone"));
    for lost in ["staged.txt", "deep folder/über.txt", "secret.env"] {
        assert_eq!(read(lost), None, "{lost} went with the worktree");
    }
}

#[test]
fn a_fork_that_cannot_have_the_files_says_so_and_never_starts_without_them() {
    let stage = Stage::new();
    let gone = stage.roots.join("thr_gone");
    let fork_id = ThreadId::new();
    let reason = stage
        .pin(&ThreadId::new(), Some(&gone), &fork_id)
        .unwrap_err();
    refuse(&stage.roots, &fork_id, &reason).unwrap();
    for thread in [fork_id.clone(), ThreadId::new()] {
        let error = stage.prepare(&thread, Files::Pinned).unwrap_err();
        assert!(error.contains("Couldn’t copy the files"), "{error}");
        assert!(!managed_path(&stage.roots, &thread).exists());
    }
    let grandchild = ThreadId::new();
    assert!(stage.pin(&fork_id, None, &grandchild).is_err());
    release(&stage.roots, &grandchild).unwrap();
    release(&stage.roots, &fork_id).unwrap();
    stage.assert_no_records();
}

#[test]
fn deleting_a_waiting_fork_takes_its_copy_with_it() {
    let stage = Stage::new();
    change(&stage.repo);
    let fork_id = ThreadId::new();
    stage.pin(&ThreadId::new(), None, &fork_id).unwrap();
    release(&stage.roots, &fork_id).unwrap();
    release(&stage.roots, &fork_id).unwrap();
    stage.assert_no_records();
}

#[test]
fn a_fork_of_a_fork_takes_the_kept_copy_until_that_fork_has_started_for_good() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    change(&folder);
    let child = ThreadId::new();
    stage.pin(&thread_id, Some(&folder), &child).unwrap();
    let child_folder = stage.prepare(&child, Files::Pinned).unwrap();
    fs::write(child_folder.join("edited.txt"), "the child's first turn").unwrap();

    let early = ThreadId::new();
    stage.pin(&child, None, &early).unwrap();
    assert_changed(&stage.start(&early).unwrap());

    release(&stage.roots, &child).unwrap();
    let late = ThreadId::new();
    stage.pin(&child, None, &late).unwrap();
    let late = stage.start(&late).unwrap();
    let read = fs::read_to_string(late.join("edited.txt")).unwrap();
    assert_eq!(read, "the child's first turn");
    stage.assert_no_records();
}
