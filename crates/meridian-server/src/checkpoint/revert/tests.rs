mod collisions;
mod expired;
mod history;
mod provenance;
mod refusals;
mod repositories;
#[cfg(unix)]
mod unix;
mod writes;

use super::super::Turn;
use super::super::evidence::Evidence;
use super::super::testing::write_file;
use super::*;
use chrono::Utc;
use meridian_core::domain::{CheckpointStatus, TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{CheckpointId, TurnItemId};
use meridian_core::orchestration::CheckpointCapture;
use meridian_core::revert::FileChange::{self, Delete, Recreate, Restore};
use meridian_core::revert::{FileRevert, RevertStatus};
use std::process::Command;

fn git(cwd: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&output.stdout).into_owned()
}

struct Case {
    _temp: tempfile::TempDir,
    home: PathBuf,
    app: PathBuf,
    store: CheckpointStore,
    project: ProjectId,
    thread: ThreadId,
    items: Vec<TurnItem>,
    turns: Vec<Checkpoint>,
}

impl Case {
    fn new() -> Self {
        let case = Self::plain();
        git(&case.app, &["init", "-q", "-b", "main"]);
        git(&case.app, &["add", "."]);
        git(&case.app, &["commit", "-qm", "start"]);
        case
    }

    fn plain() -> Self {
        Self::plain_in(tempfile::tempdir().unwrap())
    }

    fn plain_in(temp: tempfile::TempDir) -> Self {
        let home = real(temp.path());
        let app = home.join("app");
        let case = Self {
            store: CheckpointStore::new(home.join("data")),
            _temp: temp,
            home,
            app,
            project: ProjectId::new(),
            thread: ThreadId::new(),
            items: vec![],
            turns: vec![],
        };
        case.write("a.txt", "one\n");
        case.write("b.txt", "one\n");
        case.write("src/lib.rs", "one\n");
        case
    }

    fn workspace(&self) -> Workspace<'_> {
        Workspace {
            project_id: &self.project,
            thread_id: &self.thread,
            root: self.app.to_str().unwrap(),
        }
    }

    fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        write_file(&self.app, path, text);
    }

    fn read(&self, path: &str) -> String {
        String::from_utf8(std::fs::read(self.app.join(path)).unwrap()).unwrap()
    }

    fn exists(&self, path: &str) -> bool {
        std::fs::symlink_metadata(self.app.join(path)).is_ok()
    }

    fn remove(&self, path: &str) {
        std::fs::remove_file(self.app.join(path)).unwrap();
    }

    fn worked_in(&mut self, folder: &Path) {
        let now = Utc::now();
        self.items.push(TurnItem {
            id: TurnItemId::new(),
            thread_id: self.thread.clone(),
            run_id: None,
            parent_item_id: None,
            ordinal: 1,
            kind: TurnItemKind::ToolCall,
            status: TurnItemStatus::Completed,
            title: None,
            text: None,
            payload: Some(serde_json::json!({
                "kind": "execute", "rawInput": {"command": "make", "workdir": folder}
            })),
            created_at: now,
            updated_at: now,
        });
    }

    fn turn(&mut self, work: impl FnOnce(&Self)) -> &Checkpoint {
        let run = RunId::new();
        let evidence = Evidence::of_thread(self.items.iter(), &self.app);
        let turn = Turn {
            project_id: &self.project,
            workspace_root: self.app.to_str().unwrap(),
            thread_id: &self.thread,
            run_id: &run,
            evidence: &evidence,
            managed_worktrees: None,
        };
        let baseline = self.store.capture_baseline(&turn);
        assert_eq!(baseline.error, None);
        work(self);
        let capture = self.store.capture(&turn);
        self.record(run, capture)
    }

    fn record(&mut self, run: RunId, capture: CheckpointCapture) -> &Checkpoint {
        let turn = Checkpoint {
            id: CheckpointId::new(),
            thread_id: self.thread.clone(),
            run_id: run,
            ordinal: self.turns.len() as u32 + 1,
            status: if capture.error.is_some() {
                CheckpointStatus::Failed
            } else {
                CheckpointStatus::Completed
            },
            commit_id: capture.commit_id,
            parent_commit_id: capture.parent_commit_id,
            files: capture.files,
            diff: capture.diff,
            error: capture.error,
            folders: capture.folders,
            repositories: capture.repositories,
            workspace: capture.workspace,
            revert: None,
            created_at: Utc::now(),
        };
        self.turns.push(turn);
        self.turns.last().unwrap()
    }

    fn preview(&self, from: usize) -> RevertPreview {
        self.store
            .preview_revert(self.workspace(), &self.turns[from..])
            .unwrap()
    }

    fn revert(&mut self, from: usize) -> Applied {
        let plan = self.preview(from).plan;
        let mut recorded = None;
        let applied = self
            .store
            .revert(
                self.workspace(),
                &self.turns[from..],
                &plan,
                |repositories, kept| {
                    recorded = Some((repositories.to_vec(), kept.to_vec()));
                    Ok(())
                },
            )
            .unwrap();
        let (repositories, _) = recorded.unwrap();
        let now = Utc::now();
        self.turns[from].revert = Some(FileRevert {
            status: RevertStatus::Reverted,
            plan,
            repositories,
            files: applied.files.clone(),
            kept: applied.kept.clone(),
            error: None,
            requested_at: now,
            updated_at: now,
        });
        applied
    }

    fn undo(&mut self, from: usize) -> Applied {
        let revert = self.turns[from].revert.as_mut().unwrap();
        revert.status = RevertStatus::Undone;
        let repositories = revert.repositories.clone();
        self.store
            .undo_revert(self.workspace(), &self.turns[from], &repositories)
            .unwrap()
    }
}

fn linked_worktree(temp: tempfile::TempDir, ignored: &str) -> Case {
    let case = Case::plain_in(temp);
    std::fs::remove_dir_all(&case.app).unwrap();
    let main = case.home.join("main");
    write_file(&main, ".gitignore", ignored);
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["add", "."]);
    git(&main, &["commit", "-qm", "start"]);
    let app = case.app.to_str().unwrap();
    git(&main, &["worktree", "add", "-q", app]);
    case
}

fn files(preview: &RevertPreview) -> Vec<(&str, FileChange, bool)> {
    preview
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.change, file.edited))
        .collect()
}

#[test]
fn a_turn_is_taken_back_and_put_back_file_by_file() {
    let mut case = Case::new();
    case.turn(|case| {
        case.write("a.txt", "two\n");
        case.remove("b.txt");
        case.write("new/deep/c.txt", "new\n");
    });
    let status = git(&case.app, &["status", "--porcelain"]);
    let head = git(&case.app, &["rev-parse", "HEAD"]);
    let index = std::fs::read(case.app.join(".git/index")).unwrap();
    assert_eq!(
        files(&case.preview(0)),
        [
            ("a.txt", Restore, false),
            ("b.txt", Recreate, false),
            ("new/deep/c.txt", Delete, false)
        ]
    );
    assert_eq!(case.read("a.txt"), "two\n", "a preview changes nothing");

    let applied = case.revert(0);
    assert_eq!(applied.files, ["a.txt", "b.txt", "new/deep/c.txt"]);
    assert_eq!(applied.kept, []);
    assert_eq!(case.read("a.txt"), "one\n");
    assert_eq!(case.read("b.txt"), "one\n");
    assert!(!case.exists("new"), "folders the turn made go too");
    assert_eq!(git(&case.app, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        std::fs::read(case.app.join(".git/index")).unwrap(),
        index,
        "the user's index is left alone"
    );

    assert_eq!(case.undo(0).files, ["a.txt", "b.txt", "new/deep/c.txt"]);
    assert_eq!(case.read("a.txt"), "two\n");
    assert!(!case.exists("b.txt"));
    assert_eq!(case.read("new/deep/c.txt"), "new\n");
    assert_eq!(git(&case.app, &["status", "--porcelain"]), status);
}

#[test]
fn every_later_turn_goes_too_and_each_file_to_how_the_agent_first_found_it() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    case.write("b.txt", "mine\n");
    case.write("notes.txt", "mine\n");
    case.turn(|case| {
        case.write("a.txt", "three\n");
        case.write("b.txt", "agent\n");
    });
    case.turn(|case| case.write("c.txt", "new\n"));
    let preview = case.preview(0);
    assert_eq!(preview.turns, 3);
    assert_eq!(
        files(&preview),
        [
            ("a.txt", Restore, false),
            ("b.txt", Restore, false),
            ("c.txt", Delete, false)
        ]
    );
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    assert_eq!(case.read("b.txt"), "mine\n", "not further back than that");
    assert_eq!(case.read("notes.txt"), "mine\n");
    assert!(!case.exists("c.txt"));
}

#[test]
fn starting_at_a_later_turn_keeps_the_earlier_ones() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    case.turn(|case| case.write("a.txt", "three\n"));
    case.revert(1);
    assert_eq!(case.read("a.txt"), "two\n");
    assert_eq!(files(&case.preview(0)), [("a.txt", Restore, false)]);
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    case.undo(0);
    assert_eq!(case.read("a.txt"), "two\n");
    case.undo(1);
    assert_eq!(case.read("a.txt"), "three\n");
}

#[test]
fn what_the_user_changed_since_is_pointed_out_and_can_be_brought_back() {
    let mut case = Case::new();
    case.turn(|case| {
        case.write("a.txt", "two\n");
        case.write("b.txt", "two\n");
        case.write("c.txt", "two\n");
    });
    case.write("a.txt", "two and mine\n");
    case.remove("c.txt");
    assert_eq!(
        files(&case.preview(0)),
        [("a.txt", Restore, true), ("b.txt", Restore, false)],
        "a file that is gone already needs nothing"
    );
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    case.undo(0);
    assert_eq!(case.read("a.txt"), "two and mine\n");
    assert!(!case.exists("c.txt"));
}

#[test]
fn an_undo_that_failed_does_not_make_later_turns_look_edited() {
    let mut case = Case::new();
    case.turn(|case| case.write("b.txt", "two\n"));
    case.turn(|case| case.write("a.txt", "two\n"));
    case.revert(1);
    case.turn(|case| case.write("a.txt", "three\n"));
    case.turns[1].revert.as_mut().unwrap().updated_at = Utc::now();
    assert_eq!(
        files(&case.preview(0)),
        [("a.txt", Restore, false), ("b.txt", Restore, false)]
    );
}

#[test]
fn an_edit_between_two_turns_is_pointed_out() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    case.write("a.txt", "mine\n");
    case.turn(|case| case.write("a.txt", "three\n"));
    assert_eq!(files(&case.preview(0)), [("a.txt", Restore, true)]);
    assert_eq!(files(&case.preview(1)), [("a.txt", Restore, false)]);
}

#[test]
fn undoing_leaves_files_changed_after_the_revert() {
    let mut case = Case::new();
    case.turn(|case| {
        case.write("a.txt", "two\n");
        case.write("b.txt", "two\n");
        case.write("c.txt", "two\n");
    });
    case.revert(0);
    case.write("a.txt", "newer\n");
    case.write("c.txt", "newer\n");
    let applied = case.undo(0);
    assert_eq!(applied.files, ["b.txt"]);
    let changed = |path: &str| KeptFile {
        path: path.to_owned(),
        reason: KeptReason::ChangedSince,
    };
    assert_eq!(applied.kept, [changed("a.txt"), changed("c.txt")]);
    assert_eq!(case.read("a.txt"), "newer\n");
    assert_eq!(case.read("c.txt"), "newer\n");
}

#[test]
fn a_plan_that_no_longer_holds_touches_nothing() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    let plan = case.preview(0).plan;
    case.write("elsewhere.txt", "mine\n");
    assert_eq!(case.preview(0).plan, plan);
    case.write("a.txt", "typed while the dialog was open\n");
    let refused = case
        .store
        .revert(case.workspace(), &case.turns, &plan, |_, _| {
            panic!("nothing may be recorded")
        });
    assert!(refused.unwrap_err().contains("Review it again"));
    assert_eq!(case.read("a.txt"), "typed while the dialog was open\n");
}

#[test]
fn nothing_is_written_when_the_revert_cannot_be_recorded() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    let plan = case.preview(0).plan;
    let refused = case
        .store
        .revert(case.workspace(), &case.turns, &plan, |_, _| {
            Err("the database is full".to_owned())
        });
    assert_eq!(refused.unwrap_err(), "the database is full");
    assert_eq!(case.read("a.txt"), "two\n");
}

#[test]
fn a_revert_cut_off_midway_goes_on_and_running_it_again_is_harmless() {
    let mut case = Case::new();
    case.turn(|case| {
        case.write("a.txt", "two\n");
        case.write("b.txt", "two\n");
        case.write("c.txt", "two\n");
    });
    case.revert(0);
    let repositories = case.turns[0].revert.clone().unwrap().repositories;
    case.write("a.txt", "two\n");
    case.write("c.txt", "two\n");
    case.store = CheckpointStore::new(case.home.join("data"));
    for _ in 0..2 {
        let applied = case
            .store
            .resume_revert(case.workspace(), &case.turns[0], &repositories)
            .unwrap();
        assert_eq!(applied.files, ["a.txt", "b.txt", "c.txt"]);
        assert_eq!(applied.kept, []);
        assert_eq!(case.read("a.txt"), "one\n");
        assert!(!case.exists("c.txt"));
    }
}
