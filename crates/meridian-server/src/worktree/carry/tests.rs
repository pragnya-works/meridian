use super::super::{managed_path, prepare, remove};
use super::{Origin, git, start_from};
use meridian_core::ids::ThreadId;
use std::fs;
use std::path::{Path, PathBuf};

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

    fn worktree(&self, thread: &ThreadId, origin: Option<&Origin>) -> PathBuf {
        let repo = self.repo.to_str().unwrap();
        prepare(repo, thread, &self.roots, origin).unwrap().path
    }

    fn original(&self) -> (ThreadId, PathBuf) {
        let thread = ThreadId::new();
        let path = self.worktree(&thread, None);
        (thread, path)
    }

    fn assert_no_records(&self) {
        let records = run(&self.repo, &["for-each-ref", "refs/meridian/"]);
        assert_eq!(records, "");
        let scratch = fs::read_dir(&self.roots).unwrap().flatten();
        let mut names = scratch.map(|entry| entry.file_name().into_string().unwrap());
        assert!(names.all(|name| name.starts_with("thr_")));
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
fn a_fork_starts_from_the_files_the_original_is_working_on() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    change(&folder);
    let status = ["status", "--porcelain=v2", "--untracked-files=all"];
    let before = run(&folder, &status);
    let origin = Origin {
        thread_id,
        folder: Some(folder.clone()),
    };
    let fork_id = ThreadId::new();
    let fork = stage.worktree(&fork_id, Some(&origin));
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
    assert_eq!(run(&folder, &status), before, "the original is untouched");
    stage.assert_no_records();

    fs::write(fork.join("edited.txt"), "only in the fork").unwrap();
    assert_changed(&folder);
    let again = stage.worktree(&fork_id, Some(&origin));
    let kept = fs::read_to_string(again.join("edited.txt")).unwrap();
    assert_eq!(
        kept, "only in the fork",
        "a prepared worktree is left alone"
    );
}

#[test]
fn a_fork_of_a_thread_in_the_project_folder_takes_its_changes_along() {
    let stage = Stage::new();
    change(&stage.repo);
    let folder = stage.repo.join("deep folder");
    let origin = Origin {
        thread_id: ThreadId::new(),
        folder: Some(folder),
    };
    assert_changed(&stage.worktree(&ThreadId::new(), Some(&origin)));
    stage.assert_no_records();
}

#[test]
fn a_fork_of_unchanged_files_starts_clean() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    let folder = Some(folder);
    let fork = stage.worktree(&ThreadId::new(), Some(&Origin { thread_id, folder }));
    assert_eq!(run(&fork, &["status", "--porcelain"]), "");
    stage.assert_no_records();
}

#[test]
fn a_copy_cut_short_is_finished_the_next_time() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    change(&folder);
    let origin = Origin {
        thread_id,
        folder: Some(folder),
    };
    let fork_id = ThreadId::new();
    let start = start_from(&stage.repo, &origin, &fork_id, &stage.roots);
    let start = start.unwrap().unwrap();
    assert!(start.unsaved);
    let path = managed_path(&stage.roots, &fork_id);
    let branch = format!("meridian/{fork_id}");
    let path = path.to_str().unwrap();
    run(
        &stage.repo,
        &["worktree", "add", "-b", &branch, path, &start.commit],
    );
    assert_changed(&stage.worktree(&fork_id, Some(&origin)));
    stage.assert_no_records();
}

#[test]
fn a_fork_of_a_deleted_thread_starts_from_what_it_committed() {
    let stage = Stage::new();
    let (thread_id, folder) = stage.original();
    change(&folder);
    remove(&folder).unwrap();
    for folder in [None, Some(folder)] {
        let thread_id = thread_id.clone();
        let fork = stage.worktree(&ThreadId::new(), Some(&Origin { thread_id, folder }));
        assert!(fork.join("committed.txt").exists());
        assert!(!fork.join("staged.txt").exists());
    }
}

#[test]
fn a_folder_of_another_repository_is_not_copied() {
    let stage = Stage::new();
    let other = repository(&stage.roots.join("thr_other"));
    change(&other);
    let origin = Origin {
        thread_id: ThreadId::new(),
        folder: Some(other),
    };
    let fork = stage.worktree(&ThreadId::new(), Some(&origin));
    assert!(!fork.join("committed.txt").exists());
    assert_eq!(run(&fork, &["status", "--porcelain"]), "");
}
