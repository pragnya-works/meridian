mod ignored;
mod limits;

use super::evidence::Evidence;
use super::patches::prefix_diff;
use super::snapshot::run;
use super::staging::{LIMITS, Limits};
use super::testing::write_file;
use super::{CheckpointStore, Turn};
use ignored::config;
use meridian_core::ids::{ProjectId, RunId, ThreadId};
use meridian_core::orchestration::CheckpointCapture;
use std::path::PathBuf;
use std::process::Command;
use tempfile::tempdir;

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
        write_file(&self.workspace, path, contents);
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
fn a_folder_that_becomes_a_repository_moves_to_its_own_snapshot() {
    let case = Case::new(LIMITS);
    case.write("lib/a.rs", "one\n");
    case.baseline();
    git_in(&case.workspace.join("lib"), &["init", "-q"]);
    case.write("lib/a.rs", "one\ntwo\n");
    let capture = case.capture();
    assert_eq!(capture.error, None);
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
    case.write("a.txt", "a\nb\n");
    assert_eq!(Case::paths(&case.capture()), ["a.txt"]);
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

#[test]
fn a_turn_without_a_starting_point_is_not_blamed_for_older_changes() {
    let case = Case::new(Limits {
        changes: 1,
        ..LIMITS
    });
    case.write("a.txt", "one\n");
    case.baseline();
    case.write("a.txt", "two\n");
    case.write("b.txt", "two\n");
    let run = RunId::new();
    let workspace = case.workspace.to_str().unwrap();
    let before = case
        .store
        .capture_baseline(&turn(&case.project, workspace, &case.thread, &run));
    assert!(before.error.is_some());
    std::fs::remove_file(case.workspace.join("b.txt")).unwrap();
    let after = case
        .store
        .capture(&turn(&case.project, workspace, &case.thread, &run));
    assert!(after.error.as_deref().unwrap().contains("before this turn"));
    assert!(after.files.is_empty());
    case.baseline();
    case.write("a.txt", "three\n");
    assert_eq!(Case::paths(&case.capture()), ["a.txt"]);
}
