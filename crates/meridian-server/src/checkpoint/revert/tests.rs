//! Reverts against real folders and repositories.

#[cfg(unix)]
mod unix;

use super::super::evidence::Evidence;
use super::super::testing::write_file;
use super::super::{LIMITS, Turn};
use super::*;
use chrono::Utc;
use meridian_core::domain::{CheckpointStatus, TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{CheckpointId, TurnItemId};
use meridian_core::revert::FileRevert;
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

/// A thread in a Git project, with everything its turns recorded.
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

    /// A folder that is not a repository.
    fn plain() -> Self {
        let temp = tempfile::tempdir().unwrap();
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

    /// Says the agent worked in `folder`, outside its own.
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

    /// One turn whose agent does `work`.
    fn turn(&mut self, work: impl FnOnce(&Self)) -> &Checkpoint {
        let run = RunId::new();
        let evidence = Evidence::of_thread(&self.items, &self.app);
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
        let turn = Checkpoint {
            id: CheckpointId::new(),
            thread_id: self.thread.clone(),
            run_id: run.clone(),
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

    /// Reverts to before the turn at `from`, as the user would.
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

fn files(preview: &RevertPreview) -> Vec<(&str, FileChange, bool)> {
    preview
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.change, file.edited))
        .collect()
}

use FileChange::{Delete, Recreate, Restore};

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
    // The project's own Git state is not part of it.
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
    // The user's own work between turns.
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
    // And going further back afterwards starts from there.
    assert_eq!(files(&case.preview(0)), [("a.txt", Restore, false)]);
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    // Undone in turn, each step returns to the one before it.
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
    // The undo found nothing it could put back, and the revert holds.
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
    // Unrelated work does not matter.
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
    // As if only `b.txt` had been written.
    case.write("a.txt", "two\n");
    case.write("c.txt", "two\n");
    // A fresh host has only what was recorded.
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

#[test]
fn a_file_with_unrecorded_content_is_left_alone() {
    let mut case = Case::new();
    case.store.limits.file_bytes = 64;
    let big = |letter: &str| letter.repeat(100);
    case.write("was-big.txt", big("a"));
    case.write("both-big.txt", big("a"));
    case.write("exact.txt", "a".repeat(64));
    case.turn(|case| {
        case.write("was-big.txt", "small now\n");
        case.write("both-big.txt", big("b"));
        case.write("new-big.txt", big("c"));
        case.write("exact.txt", "b".repeat(64));
        case.write("a.txt", "two\n");
    });
    // Small when the turn ended, large by now: undoing could not restore it.
    case.write("a.txt", big("z"));
    case.write("b.txt", "unrelated\n");
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("exact.txt", Restore, false)]);
    let kept = ["a.txt", "both-big.txt", "new-big.txt", "was-big.txt"].map(|path| KeptFile {
        path: path.to_owned(),
        reason: KeptReason::ContentNotRecorded,
    });
    assert_eq!(preview.kept, kept);
    case.revert(0);
    assert_eq!(case.read("exact.txt"), "a".repeat(64));
    assert_eq!(case.read("new-big.txt"), big("c"));
    assert_eq!(case.read("was-big.txt"), "small now\n");
    assert_eq!(case.read("a.txt"), big("z"));
    assert_eq!(LIMITS.file_bytes, 10 * 1024 * 1024);
}

#[test]
fn an_ignored_file_is_never_overwritten() {
    let mut case = Case::new();
    case.write(".env", "KEY=before\n");
    case.turn(|case| {
        case.write(".env", "KEY=agent\n");
        case.write("a.txt", "two\n");
    });
    case.write(".gitignore", ".env\n");
    case.write(".env", "KEY=mine\n");
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("a.txt", Restore, false)]);
    assert_eq!(
        preview.kept,
        [KeptFile {
            path: ".env".into(),
            reason: KeptReason::ContentNotRecorded
        }]
    );
    case.revert(0);
    assert_eq!(case.read(".env"), "KEY=mine\n");
}

#[test]
fn a_file_the_turn_made_git_ignore_is_not_touched() {
    let mut case = Case::new();
    case.write(".env", "KEY=1\n");
    case.turn(|case| case.write(".gitignore", ".env\n"));
    let preview = case.preview(0);
    assert_eq!(files(&preview), [(".gitignore", Delete, false)]);
    assert_eq!(preview.kept, []);
    case.revert(0);
    assert_eq!(case.read(".env"), "KEY=1\n");
}

#[test]
fn files_and_folders_can_trade_places() {
    let mut case = Case::new();
    case.write("thing", "a file\n");
    case.write("box/inner.txt", "in a folder\n");
    case.turn(|case| {
        case.remove("thing");
        case.write("thing/now/deep.txt", "a folder\n");
        std::fs::remove_dir_all(case.app.join("box")).unwrap();
        case.write("box", "a file\n");
    });
    case.revert(0);
    assert_eq!(case.read("thing"), "a file\n");
    assert_eq!(case.read("box/inner.txt"), "in a folder\n");
    case.undo(0);
    assert_eq!(case.read("thing/now/deep.txt"), "a folder\n");
    assert_eq!(case.read("box"), "a file\n");
}

#[test]
fn what_stands_in_the_way_of_a_file_is_pointed_out_and_comes_back() {
    let mut case = Case::new();
    case.turn(|case| case.remove("a.txt"));
    // The user puts a folder where the file was.
    case.write("a.txt/mine.txt", "mine\n");
    assert_eq!(
        files(&case.preview(0)),
        [("a.txt", Recreate, false), ("a.txt/mine.txt", Delete, true)],
        "the user's own file is the one to warn about"
    );
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    case.undo(0);
    assert_eq!(case.read("a.txt/mine.txt"), "mine\n");
}

#[test]
fn an_ignored_file_inside_a_folder_in_the_way_is_not_lost() {
    let mut case = Case::new();
    case.write(".gitignore", "*.log\n");
    case.turn(|case| {
        case.remove("a.txt");
        case.write("b.txt", "two\n");
    });
    case.write("a.txt/keep.log", "mine\n");
    let applied = case.revert_partly(0);
    assert_eq!(applied.files, ["b.txt"]);
    assert_eq!(case.read("a.txt/keep.log"), "mine\n");
}

impl Case {
    /// A revert where some file cannot be changed.
    fn revert_partly(&mut self, from: usize) -> Applied {
        let applied = self.revert(from);
        let preview_kept = self.turns[from].revert.as_ref().unwrap().kept.len();
        assert_eq!(preview_kept, applied.kept.len());
        applied
    }
}

#[test]
fn odd_names_and_contents_survive_byte_for_byte() {
    let mut case = Case::new();
    let names = [
        " leading space.txt",
        "quote\"d.txt",
        "ünïcödé.txt",
        "tab\there.txt",
        "line\nbreak.txt",
        "-dash.txt",
        "star*.txt",
        ":(literal)magic.txt",
    ];
    let content = b"\x00\xff\r\nno newline at end".as_slice();
    for name in names {
        case.write(name, content);
    }
    case.write("crlf.txt", "one\r\ntwo\r\n");
    case.write(".gitattributes", "*.txt text eol=lf\n");
    case.write("empty.txt", "");
    case.turn(|case| {
        for name in names {
            case.write(name, "gone\n");
        }
        case.write("crlf.txt", "x\n");
        case.write("empty.txt", "not empty\n");
    });
    let applied = case.revert(0);
    assert_eq!(applied.files.len(), names.len() + 2);
    assert_eq!(applied.kept, []);
    for name in names {
        assert_eq!(
            std::fs::read(case.app.join(name)).unwrap(),
            content,
            "{name:?}"
        );
    }
    assert_eq!(case.read("crlf.txt"), "one\r\ntwo\r\n");
    assert_eq!(case.read("empty.txt"), "");
}

#[test]
fn a_change_of_case_alone_is_taken_back() {
    let mut case = Case::new();
    case.write("Readme.md", "one\n");
    case.turn(|case| {
        std::fs::rename(case.app.join("Readme.md"), case.app.join("README.md")).unwrap();
    });
    let names = |case: &Case| {
        let mut names = std::fs::read_dir(&case.app)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.eq_ignore_ascii_case("readme.md"))
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    // A Git that ignores case may not have seen the rename at all.
    if case.turns[0].files.is_empty() {
        return;
    }
    let applied = case.revert(0);
    assert_eq!(applied.kept, []);
    assert_eq!(names(&case), ["Readme.md"]);
    assert_eq!(case.read("Readme.md"), "one\n");
    case.undo(0);
    assert_eq!(names(&case), ["README.md"]);
}

#[test]
fn a_folder_that_is_not_a_repository_works_the_same() {
    let mut case = Case::plain();
    case.write("node_modules/x/index.js", "dependency\n");
    case.turn(|case| {
        case.write("a.txt", "two\n");
        case.write("node_modules/x/index.js", "changed\n");
    });
    assert_eq!(case.revert(0).files, ["a.txt"]);
    assert_eq!(case.read("a.txt"), "one\n");
    assert_eq!(case.read("node_modules/x/index.js"), "changed\n");
}

#[test]
fn repositories_inside_the_folder_are_reverted_too() {
    let mut case = Case::new();
    case.write("vendor/lib/x.txt", "one\n");
    case.write("vendor/lib/deep/er/y.txt", "one\n");
    git(&case.app.join("vendor/lib"), &["init", "-q"]);
    git(&case.app.join("vendor/lib/deep/er"), &["init", "-q"]);
    case.turn(|case| {
        case.write("vendor/lib/x.txt", "two\n");
        case.write("vendor/lib/deep/er/y.txt", "two\n");
        case.write("vendor/lib/deep/er/z.txt", "new\n");
    });
    // Only the inner repositories changed, and only one of them later on.
    case.turn(|case| case.write("vendor/lib/deep/er/y.txt", "three\n"));
    let expected = [
        "vendor/lib/deep/er/y.txt",
        "vendor/lib/deep/er/z.txt",
        "vendor/lib/x.txt",
    ];
    assert_eq!(case.revert(0).files, expected);
    assert_eq!(case.read("vendor/lib/x.txt"), "one\n");
    assert_eq!(case.read("vendor/lib/deep/er/y.txt"), "one\n");
    assert!(!case.exists("vendor/lib/deep/er/z.txt"));
    assert_eq!(case.undo(0).files, expected);
    assert_eq!(case.read("vendor/lib/deep/er/y.txt"), "three\n");
    // The next turn compares with what is there now.
    case.turn(|case| case.write("vendor/lib/x.txt", "four\n"));
    assert_eq!(case.turns[2].files.len(), 1);
}

#[test]
fn a_repository_the_turn_created_stays() {
    let mut case = Case::new();
    case.turn(|case| {
        case.write("fresh/main.rs", "fn main() {}\n");
        git(&case.app.join("fresh"), &["init", "-q"]);
        case.write("a.txt", "two\n");
    });
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("a.txt", Restore, false)]);
    assert_eq!(
        preview.kept,
        [KeptFile {
            path: "fresh/main.rs".into(),
            reason: KeptReason::NotRecorded
        }]
    );
    case.revert(0);
    assert!(case.exists("fresh/main.rs") && case.exists("fresh/.git"));
}

#[test]
fn a_file_now_inside_another_repository_stays() {
    let mut case = Case::new();
    case.turn(|case| case.write("part/x.txt", "new\n"));
    git(&case.app.join("part"), &["init", "-q"]);
    let preview = case.preview(0);
    assert_eq!(files(&preview), []);
    assert!(preview.kept.is_empty(), "already gone from this repository");
    // And one the turn deleted does not come back into it.
    case.turn(|case| case.remove("src/lib.rs"));
    case.write("src/other.rs", "mine\n");
    git(&case.app.join("src"), &["init", "-q"]);
    let preview = case.preview(1);
    assert_eq!(files(&preview), []);
    assert_eq!(preview.kept[0].reason, KeptReason::NotRecorded);
}

#[test]
fn work_in_another_worktree_is_reverted_there() {
    let mut case = Case::new();
    let fix = case.home.join("fix");
    git(
        &case.app,
        &["worktree", "add", "-q", "-b", "fix", fix.to_str().unwrap()],
    );
    std::fs::create_dir(fix.join("inner")).unwrap();
    std::fs::write(fix.join("inner/y.txt"), "one\n").unwrap();
    git(&fix.join("inner"), &["init", "-q"]);
    let fixed = fix.clone();
    case.worked_in(&fix);
    case.turn(|case| {
        std::fs::write(fixed.join("a.txt"), "two\n").unwrap();
        std::fs::write(fixed.join("inner/y.txt"), "two\n").unwrap();
        case.write("a.txt", "two\n");
    });
    assert_eq!(case.turns[0].folders, [fix.display().to_string()]);
    let applied = case.revert(0);
    assert_eq!(applied.files.len(), 3);
    assert_eq!(applied.kept, []);
    let there = |path: &str| std::fs::read_to_string(fix.join(path)).unwrap();
    assert_eq!(there("a.txt"), "one\n");
    assert_eq!(there("inner/y.txt"), "one\n");
    assert_eq!(case.read("a.txt"), "one\n");
    case.undo(0);
    assert_eq!(there("a.txt"), "two\n");
    assert_eq!(there("inner/y.txt"), "two\n");

    // A worktree that was removed since cannot take part, and says so.
    git(
        &case.app,
        &["worktree", "remove", "--force", fix.to_str().unwrap()],
    );
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("a.txt", Restore, false)]);
    assert_eq!(preview.kept.len(), 2);
    assert!(
        matches!(&preview.kept[0].reason, KeptReason::Failed { message } if message.contains("no longer there"))
    );
}

#[test]
fn another_threads_agent_in_the_same_files_holds_a_revert_off() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    case.revert(0);
    let repositories = case.turns[0].revert.clone().unwrap().repositories;
    let (other, run) = (ThreadId::new(), RunId::new());
    let evidence = Evidence::default();
    let app = case.app.clone();
    let inside = app.join("src");
    let beside = case.home.join("app-two");
    std::fs::create_dir(&beside).unwrap();
    for (folder, busy) in [(&app, true), (&inside, true), (&beside, false)] {
        let turn = Turn {
            project_id: &case.project,
            workspace_root: folder.to_str().unwrap(),
            thread_id: &other,
            run_id: &run,
            evidence: &evidence,
            managed_worktrees: None,
        };
        case.store.capture_baseline(&turn);
        let undo = case
            .store
            .undo_revert(case.workspace(), &case.turns[0], &repositories);
        let preview = case.store.preview_revert(case.workspace(), &case.turns);
        assert_eq!(undo.is_err(), busy, "{folder:?}");
        assert_eq!(preview.is_err(), busy, "{folder:?}");
        case.store.capture(&turn);
        case.store
            .resume_revert(case.workspace(), &case.turns[0], &repositories)
            .unwrap();
    }
}

#[test]
fn a_thread_that_moved_to_another_folder_cannot_revert_the_old_one() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    let moved = case.home.join("moved");
    std::fs::create_dir(&moved).unwrap();
    let error = case
        .store
        .preview_revert(
            Workspace {
                root: moved.to_str().unwrap(),
                ..case.workspace()
            },
            &case.turns,
        )
        .unwrap_err();
    assert!(error.contains("another folder"), "{error}");
}

#[test]
fn turns_recorded_before_reverts_existed_can_be_reverted() {
    let mut case = Case::new();
    case.write("inner/x.txt", "one\n");
    git(&case.app.join("inner"), &["init", "-q"]);
    case.turn(|case| {
        case.write("a.txt", "two\n");
        case.write("inner/x.txt", "two\n");
    });
    case.turns[0].workspace = None;
    case.turns[0].repositories.clear();
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("a.txt", Restore, false)]);
    assert_eq!(
        preview.kept,
        [KeptFile {
            path: "inner/x.txt".into(),
            reason: KeptReason::NotRecorded
        }]
    );
}

#[test]
fn a_turn_that_was_not_recorded_is_counted() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    case.turn(|case| case.write("b.txt", "two\n"));
    let lost = &mut case.turns[1];
    lost.status = CheckpointStatus::Failed;
    lost.error = Some("disk full".into());
    (lost.commit_id, lost.parent_commit_id) = (None, None);
    lost.files.clear();
    let preview = case.preview(0);
    assert_eq!((preview.turns, preview.unrecorded_turns), (2, 1));
    case.revert(0);
    assert_eq!(case.read("b.txt"), "two\n");
}

#[test]
fn missing_snapshots_are_an_error_and_not_a_deletion() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    std::fs::remove_dir_all(case.home.join("data")).unwrap();
    let error = case
        .store
        .preview_revert(case.workspace(), &case.turns)
        .unwrap_err();
    assert!(error.contains("no longer there"), "{error}");
    assert_eq!(case.read("a.txt"), "two\n");
}

#[test]
fn a_revert_with_nothing_left_to_do_says_so() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    case.write("a.txt", "one\n");
    let preview = case.preview(0);
    assert_eq!(files(&preview), []);
    let error = case
        .store
        .revert(case.workspace(), &case.turns, &preview.plan, |_, _| Ok(()))
        .unwrap_err();
    assert!(error.contains("already"), "{error}");
}

#[test]
fn names_that_leave_the_workspace_are_refused() {
    let root = Path::new("/project");
    for name in [
        "../x",
        "/etc/passwd",
        "a/../../x",
        ".git/config",
        "a/.GIT/x",
        "",
    ] {
        assert!(Target::new(root, name.as_bytes()).is_none(), "{name:?}");
    }
    assert!(Target::new(root, b"a/.github/x").is_some());
}
