use super::*;
use meridian_core::revert::{KeptReason, RevertWarning};

fn present_before(preview: &RevertPreview) -> Vec<&str> {
    preview
        .kept
        .iter()
        .filter(|file| file.reason == KeptReason::PresentBefore)
        .map(|file| file.path.as_str())
        .collect()
}

fn ignoring(patterns: &str) -> Case {
    let case = Case::plain();
    case.write(".gitignore", patterns);
    case.write(".env", "SECRET=mine\n");
    git(&case.app, &["init", "-q", "-b", "main"]);
    git(&case.app, &["add", "."]);
    git(&case.app, &["commit", "-qm", "start"]);
    case
}

#[test]
fn a_file_that_stops_being_ignored_is_not_deleted() {
    let mut case = ignoring(".env\n");
    case.turn(|case| {
        case.write(".gitignore", "dist\n");
        case.write("new.txt", "new\n");
    });
    let preview = case.preview(0);
    assert_eq!(present_before(&preview), [".env"]);
    assert_eq!(preview.warnings, []);
    case.revert(0);
    assert_eq!(case.read(".env"), "SECRET=mine\n");
    assert!(!case.exists("new.txt"));
}

#[test]
fn a_folder_that_stops_being_ignored_is_not_deleted() {
    let mut case = ignoring("cache/\n");
    case.write("cache/deep/built.bin", "mine\n");
    case.turn(|case| case.write(".gitignore", "\n"));
    assert_eq!(present_before(&case.preview(0)), ["cache/deep/built.bin"]);
    case.revert(0);
    assert_eq!(case.read("cache/deep/built.bin"), "mine\n");
}

#[test]
fn a_file_the_turn_created_under_a_rule_it_removed_is_deleted() {
    let mut case = ignoring("cache/\n");
    case.turn(|case| {
        case.write(".gitignore", "\n");
        case.write("cache/built.bin", "new\n");
    });
    case.revert(0);
    assert!(!case.exists("cache/built.bin"));
}

#[test]
fn dependencies_survive_the_agent_making_a_plain_folder_a_repository() {
    let mut case = Case::plain();
    case.write("node_modules/p/index.js", "installed before\n");
    case.turn(|case| {
        git(&case.app, &["init", "-q"]);
        case.write("a.txt", "agent\n");
    });
    assert_eq!(
        present_before(&case.preview(0)),
        ["node_modules/p/index.js"]
    );
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    assert_eq!(case.read("node_modules/p/index.js"), "installed before\n");
}

#[test]
fn removing_a_nested_repository_folder_does_not_delete_what_was_in_it() {
    let mut case = Case::new();
    let library = case.app.join("vendor/lib");
    write_file(&library, "code.rs", "committed\n");
    git(&library, &["init", "-q"]);
    git(&library, &["add", "."]);
    git(&library, &["commit", "-qm", "lib"]);
    write_file(&library, "draft.rs", "not committed\n");
    case.turn(|case| std::fs::remove_dir_all(case.app.join("vendor/lib/.git")).unwrap());
    let preview = case.preview(0);
    assert_eq!(
        present_before(&preview),
        ["vendor/lib/code.rs", "vendor/lib/draft.rs"]
    );
    assert_eq!(files(&preview), []);
    assert!(
        case.store
            .revert(case.workspace(), &case.turns, &preview.plan, |_, _| Ok(()))
            .is_err()
    );
    assert_eq!(case.read("vendor/lib/code.rs"), "committed\n");
    assert_eq!(case.read("vendor/lib/draft.rs"), "not committed\n");
}

#[test]
fn two_threads_working_in_one_folder_at_once_are_pointed_out() {
    let mut case = Case::new();
    let other = ThreadId::new();
    let run = RunId::new();
    let evidence = Evidence::default();
    let root = case.app.to_str().unwrap().to_owned();
    let neighbour = Turn {
        project_id: &case.project.clone(),
        workspace_root: &root,
        thread_id: &other,
        run_id: &run,
        evidence: &evidence,
        managed_worktrees: None,
    };
    let store = case.store.clone();
    case.turn(|case| {
        store.capture_baseline(&neighbour);
        case.write("a.txt", "two\n");
        store.capture(&neighbour);
    });
    assert_eq!(case.preview(0).warnings, [RevertWarning::SharedFolder]);
}

#[test]
fn a_turn_finished_after_a_restart_is_pointed_out() {
    let mut case = Case::new();
    let run = RunId::new();
    let root = case.app.to_str().unwrap().to_owned();
    let evidence = Evidence::default();
    let (project, thread) = (case.project.clone(), case.thread.clone());
    let turn = Turn {
        project_id: &project,
        workspace_root: &root,
        thread_id: &thread,
        run_id: &run,
        evidence: &evidence,
        managed_worktrees: None,
    };
    case.store.capture_baseline(&turn);
    case.write("a.txt", "agent\n");
    case.store = CheckpointStore::new(case.home.join("data"));
    case.write("b.txt", "written while closed\n");
    let capture = case.store.capture(&turn);
    case.record(run.clone(), capture);
    let preview = case.preview(0);
    assert_eq!(preview.warnings, [RevertWarning::Interrupted]);
    assert_eq!(preview.files.len(), 2);
}

#[test]
fn a_turn_recorded_without_history_is_pointed_out_and_still_reverts() {
    let mut case = ignoring(".env\n");
    case.turn(|case| case.write("a.txt", "two\n"));
    let repository = case.store.repository(&case.project, "");
    let shadow = Base::bare(&repository);
    let strip = |commit: &str, parent: Option<&str>| {
        let tree = format!("{commit}^{{tree}}");
        let mut args = vec![
            "commit-tree",
            tree.as_str(),
            "-m",
            "Meridian checkpoint old",
        ];
        args.extend(parent.into_iter().flat_map(|parent| ["-p", parent]));
        shadow.git_stdout(&args, false).unwrap()
    };
    let turn = &case.turns[0];
    let before = strip(turn.parent_commit_id.as_deref().unwrap(), None);
    let after = strip(turn.commit_id.as_deref().unwrap(), Some(&before));
    case.turns[0].parent_commit_id = Some(before);
    case.turns[0].commit_id = Some(after);
    assert_eq!(case.preview(0).warnings, [RevertWarning::Unchecked]);
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
}

#[test]
fn a_file_added_to_a_folder_that_was_empty_is_taken_back() {
    let mut case = Case::new();
    std::fs::create_dir(case.app.join("new")).unwrap();
    case.turn(|case| case.write("new/main.rs", "agent\n"));
    case.revert(0);
    assert!(!case.exists("new/main.rs"));
}

#[test]
fn a_file_added_beside_ignored_ones_is_taken_back() {
    let mut case = ignoring("*.log\n");
    case.write("logs/old.log", "mine\n");
    case.turn(|case| case.write("logs/README.md", "agent\n"));
    assert_eq!(present_before(&case.preview(0)), [""; 0]);
    case.revert(0);
    assert!(!case.exists("logs/README.md"));
    assert!(case.exists("logs/old.log"));
}

#[test]
fn an_ignored_file_beside_others_that_stops_being_ignored_is_not_deleted() {
    let mut case = ignoring("*.log\n");
    case.write("logs/old.log", "mine\n");
    case.turn(|case| case.write(".gitignore", "\n"));
    assert_eq!(present_before(&case.preview(0)), ["logs/old.log"]);
}

#[test]
fn a_discarded_neighbour_does_not_taint_the_real_turn() {
    let mut case = Case::new();
    case.turn(|case| {
        let other = ThreadId::new();
        let run = RunId::new();
        let neighbour = Turn {
            project_id: &case.project,
            workspace_root: case.app.to_str().unwrap(),
            thread_id: &other,
            run_id: &run,
            evidence: &Evidence::default(),
            managed_worktrees: None,
        };
        assert_eq!(case.store.capture_baseline(&neighbour).error, None);
        case.store.discard_baseline(&case.project, &other, &run);
        case.write("a.txt", "agent\n");
    });
    assert_eq!(case.preview(0).warnings, []);
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
}

#[test]
fn a_neighbour_still_being_recorded_counts_as_sharing_the_folder() {
    let mut case = Case::new();
    let (project, other, run) = (ProjectId::new(), ThreadId::new(), RunId::new());
    case.turn(|case| {
        case.store.announce(&Turn {
            project_id: &project,
            workspace_root: case.app.to_str().unwrap(),
            thread_id: &other,
            run_id: &run,
            evidence: &Evidence::default(),
            managed_worktrees: None,
        });
        case.write("a.txt", "agent\n");
    });
    let early = case.store.preview_revert(case.workspace(), &case.turns);
    assert!(early.is_err(), "the neighbour may still be writing");
    case.store.discard_baseline(&project, &other, &run);
    assert_eq!(case.preview(0).warnings, [RevertWarning::SharedFolder]);
}

#[test]
fn a_late_record_for_an_earlier_turn_leaves_the_newer_turns_snapshot_alone() {
    let mut case = Case::new();
    let (project, thread, app) = (case.project.clone(), case.thread.clone(), case.app.clone());
    let (run, evidence) = (RunId::new(), Evidence::default());
    let earlier = Turn {
        project_id: &project,
        workspace_root: app.to_str().unwrap(),
        thread_id: &thread,
        run_id: &run,
        evidence: &evidence,
        managed_worktrees: None,
    };
    assert_eq!(case.store.capture_baseline(&earlier).error, None);
    case.turn(|case| {
        case.write("a.txt", "agent\n");
        let late = case.store.capture(&earlier);
        assert!(late.error.is_some() && late.commit_id.is_none());
    });
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
}
