use super::{Case, files, git};
use crate::checkpoint::Turn;
use crate::checkpoint::evidence::Evidence;
use crate::checkpoint::revert::*;
use meridian_core::domain::CheckpointStatus;
use meridian_core::revert::FileChange::Restore;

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
