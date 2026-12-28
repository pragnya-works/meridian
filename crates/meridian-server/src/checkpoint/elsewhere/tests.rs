mod boundaries;

use super::super::{CheckpointStore, Turn};
use super::real;
use crate::checkpoint::evidence::Evidence;
use chrono::Utc;
use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{ProjectId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::CheckpointCapture;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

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
        let evidence = Evidence::of_thread(self.items.iter(), &self.app);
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
        let evidence = Evidence::of_turn(self.items.iter(), run, &self.app);
        self.take(&self.thread, run, &evidence, true)
    }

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
