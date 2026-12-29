use super::*;
use meridian_core::revert::{KeptReason, RevertWarning};

fn side_branch(case: &Case) {
    git(&case.app, &["switch", "-qc", "other"]);
    case.write("a.txt", "other\n");
    case.write("other.txt", "other\n");
    git(&case.app, &["add", "."]);
    git(&case.app, &["commit", "-qm", "other work"]);
    git(&case.app, &["switch", "-q", "main"]);
}

fn commit(case: &Case, path: &str, text: &str) {
    case.write(path, text);
    git(&case.app, &["add", path]);
    git(&case.app, &["commit", "-qm", path]);
}

fn left_alone(preview: &RevertPreview) -> Vec<&str> {
    preview
        .kept
        .iter()
        .filter(|file| file.reason == KeptReason::HistoryChanged)
        .map(|file| file.path.as_str())
        .collect()
}

fn refused(case: &mut Case) {
    let preview = case.preview(0);
    assert_eq!(files(&preview), [], "nothing is offered");
    assert!(!left_alone(&preview).is_empty(), "{preview:?}");
    let before = git(&case.app, &["status", "--porcelain"]);
    let error = case
        .store
        .revert(case.workspace(), &case.turns, &preview.plan, |_, _| Ok(()))
        .unwrap_err();
    assert_eq!(error, "None of these files can be put back safely.");
    assert_eq!(git(&case.app, &["status", "--porcelain"]), before);
}

#[test]
fn switching_to_another_branch_during_a_turn_leaves_its_files_alone() {
    let mut case = Case::new();
    side_branch(&case);
    case.turn(|case| drop(git(&case.app, &["switch", "-q", "other"])));
    refused(&mut case);
    assert_eq!(case.read("a.txt"), "other\n");
    assert_eq!(case.read("other.txt"), "other\n");
}

#[test]
fn committing_on_another_branch_and_staying_there_leaves_files_alone() {
    let mut case = Case::new();
    side_branch(&case);
    case.turn(|case| {
        git(&case.app, &["switch", "-q", "other"]);
        commit(case, "a.txt", "agent on other\n");
    });
    refused(&mut case);
}

#[test]
fn fast_forwarding_to_commits_from_elsewhere_leaves_files_alone() {
    let mut case = Case::new();
    side_branch(&case);
    case.turn(|case| drop(git(&case.app, &["merge", "-q", "--ff-only", "other"])));
    refused(&mut case);
    assert!(case.exists("other.txt"));
}

#[test]
fn a_merge_commit_leaves_files_alone() {
    let mut case = Case::new();
    side_branch(&case);
    commit(&case, "b.txt", "main moved on\n");
    case.turn(|case| drop(git(&case.app, &["merge", "-q", "--no-edit", "other"])));
    refused(&mut case);
}

#[test]
fn an_unfinished_merge_leaves_files_alone() {
    let mut case = Case::new();
    side_branch(&case);
    commit(&case, "a.txt", "main conflicts\n");
    case.turn(|case| {
        let mut merge = Command::new("git");
        merge.current_dir(&case.app).args(["merge", "-q", "other"]);
        for key in crate::git::SCRUBBED_ENV {
            merge.env_remove(key);
        }
        assert!(!merge.output().unwrap().status.success());
    });
    refused(&mut case);
}

#[test]
fn rebasing_leaves_files_alone() {
    let mut case = Case::new();
    side_branch(&case);
    commit(&case, "b.txt", "main moved on\n");
    case.turn(|case| drop(git(&case.app, &["rebase", "-q", "other"])));
    refused(&mut case);
}

#[test]
fn resetting_to_an_older_commit_leaves_files_alone() {
    let mut case = Case::new();
    commit(&case, "a.txt", "second\n");
    case.turn(|case| drop(git(&case.app, &["reset", "-q", "--hard", "HEAD~1"])));
    refused(&mut case);
    assert_eq!(case.read("a.txt"), "one\n");
}

#[test]
fn popping_a_stash_leaves_files_alone() {
    let mut case = Case::new();
    case.write("a.txt", "stashed by the user\n");
    git(&case.app, &["stash", "push", "-q"]);
    case.turn(|case| drop(git(&case.app, &["stash", "pop", "-q"])));
    refused(&mut case);
    assert_eq!(case.read("a.txt"), "stashed by the user\n");
}

#[test]
fn stashing_the_users_work_is_taken_back() {
    let mut case = Case::new();
    case.write("a.txt", "not committed\n");
    case.turn(|case| drop(git(&case.app, &["stash", "push", "-q"])));
    case.revert(0);
    assert_eq!(case.read("a.txt"), "not committed\n");
}

#[test]
fn the_agents_own_commits_stay_while_their_files_go_back() {
    let mut case = Case::new();
    case.turn(|case| {
        commit(case, "a.txt", "two\n");
        commit(case, "new.txt", "new\n");
    });
    let head = git(&case.app, &["rev-parse", "HEAD"]);
    let preview = case.preview(0);
    assert_eq!(preview.warnings, [RevertWarning::CommitsStay]);
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    assert!(!case.exists("new.txt"));
    assert_eq!(git(&case.app, &["rev-parse", "HEAD"]), head);
}

#[test]
fn a_new_branch_an_amend_a_cherry_pick_and_a_git_revert_are_the_agents_own() {
    let mut case = Case::new();
    side_branch(&case);
    case.turn(|case| {
        git(&case.app, &["switch", "-qc", "feature"]);
        commit(case, "b.txt", "two\n");
        case.write("b.txt", "three\n");
        git(&case.app, &["commit", "-qa", "--amend", "--no-edit"]);
        git(&case.app, &["cherry-pick", "other"]);
        git(&case.app, &["revert", "--no-edit", "HEAD"]);
    });
    assert_eq!(left_alone(&case.preview(0)), [""; 0]);
    let head = git(&case.app, &["rev-parse", "feature"]);
    case.revert(0);
    assert_eq!(
        git(&case.app, &["branch", "--show-current"]).trim(),
        "feature"
    );
    assert_eq!(git(&case.app, &["rev-parse", "HEAD"]), head);
    assert_eq!(case.read("b.txt"), "one\n");
}

#[test]
fn visiting_another_branch_and_coming_back_changes_nothing_about_the_revert() {
    let mut case = Case::new();
    side_branch(&case);
    case.turn(|case| {
        git(&case.app, &["switch", "-q", "other"]);
        commit(case, "other.txt", "more\n");
        git(&case.app, &["switch", "-q", "main"]);
        case.write("a.txt", "two\n");
    });
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
}

#[test]
fn a_first_commit_in_an_empty_repository_is_the_agents_own() {
    let mut case = Case::plain();
    git(&case.app, &["init", "-q", "-b", "main"]);
    case.turn(|case| {
        git(&case.app, &["add", "a.txt"]);
        git(&case.app, &["commit", "-qm", "first"]);
        case.write("a.txt", "two\n");
    });
    assert_eq!(case.preview(0).warnings, [RevertWarning::CommitsStay]);
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
}

#[test]
fn committing_the_agents_work_afterwards_keeps_it_revertible() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    git(&case.app, &["commit", "-qam", "keep it"]);
    let head = git(&case.app, &["rev-parse", "HEAD"]);
    let preview = case.preview(0);
    assert_eq!(preview.warnings, [RevertWarning::CommitsStay]);
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    assert_eq!(git(&case.app, &["rev-parse", "HEAD"]), head);
}

#[test]
fn switching_branches_after_a_turn_leaves_its_files_alone() {
    let mut case = Case::new();
    git(&case.app, &["branch", "old"]);
    commit(&case, "b.txt", "main only\n");
    case.turn(|case| case.write("a.txt", "two\n"));
    git(&case.app, &["switch", "-q", "old"]);
    refused(&mut case);
    assert_eq!(case.read("a.txt"), "two\n");
    git(&case.app, &["switch", "-q", "main"]);
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
}

#[test]
fn switching_branches_after_the_review_asks_for_another() {
    let mut case = Case::new();
    git(&case.app, &["branch", "old"]);
    commit(&case, "b.txt", "main only\n");
    case.turn(|case| case.write("a.txt", "two\n"));
    let plan = case.preview(0).plan;
    git(&case.app, &["switch", "-q", "old"]);
    let error = case
        .store
        .revert(case.workspace(), &case.turns, &plan, |_, _| Ok(()))
        .unwrap_err();
    assert!(error.contains("Review it again"), "{error}");
    assert_eq!(case.read("a.txt"), "two\n");
}

#[test]
fn only_files_reaching_back_past_a_branch_change_are_left_alone() {
    let mut case = Case::new();
    side_branch(&case);
    case.turn(|case| case.write("src/lib.rs", "first turn\n"));
    case.turn(|case| drop(git(&case.app, &["switch", "-q", "other"])));
    case.turn(|case| case.write("b.txt", "third turn\n"));
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("b.txt", Restore, false)]);
    assert!(left_alone(&preview).contains(&"src/lib.rs"));
    case.revert(0);
    assert_eq!(case.read("b.txt"), "one\n");
    assert_eq!(case.read("src/lib.rs"), "first turn\n");
}

#[test]
fn a_branch_change_in_one_nested_repository_spares_the_others() {
    let mut case = Case::new();
    let library = case.app.join("vendor/lib");
    write_file(&library, "code.rs", "one\n");
    git(&library, &["init", "-q", "-b", "main"]);
    git(&library, &["add", "."]);
    git(&library, &["commit", "-qm", "lib"]);
    git(&library, &["switch", "-qc", "other"]);
    write_file(&library, "code.rs", "other\n");
    git(&library, &["commit", "-qam", "other"]);
    git(&library, &["switch", "-q", "main"]);
    case.turn(|case| {
        case.write("a.txt", "two\n");
        git(&case.app.join("vendor/lib"), &["switch", "-q", "other"]);
    });
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("a.txt", Restore, false)]);
    assert_eq!(left_alone(&preview), ["vendor/lib/code.rs"]);
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    assert_eq!(case.read("vendor/lib/code.rs"), "other\n");
}

#[test]
fn undo_does_not_write_onto_another_branch() {
    let mut case = Case::new();
    git(&case.app, &["branch", "old"]);
    commit(&case, "b.txt", "main only\n");
    case.turn(|case| case.write("a.txt", "two\n"));
    case.revert(0);
    git(&case.app, &["switch", "-q", "old"]);
    let applied = case.undo(0);
    assert_eq!(applied.files, [""; 0]);
    assert_eq!(applied.kept[0].reason, KeptReason::HistoryChanged);
    assert_eq!(case.read("a.txt"), "one\n");
}

#[test]
fn a_revert_cut_off_does_not_finish_onto_another_branch() {
    let mut case = Case::new();
    git(&case.app, &["branch", "old"]);
    commit(&case, "b.txt", "main only\n");
    case.turn(|case| {
        case.write("a.txt", "two\n");
        case.write("new.txt", "new\n");
    });
    let plan = case.preview(0).plan;
    let mut recorded = Vec::new();
    let stopped = case
        .store
        .revert(case.workspace(), &case.turns, &plan, |repositories, _| {
            recorded = repositories.to_vec();
            Err("Meridian is shutting down.".to_owned())
        })
        .unwrap_err();
    assert!(stopped.contains("shutting down"));
    case.remove("new.txt");
    git(&case.app, &["switch", "-q", "old"]);
    let applied = case
        .store
        .resume_revert(case.workspace(), &case.turns[0], &recorded)
        .unwrap();
    assert_eq!(applied.files, ["new.txt"], "already gone, so already done");
    assert_eq!(applied.kept[0].path, "a.txt");
    assert_eq!(applied.kept[0].reason, KeptReason::HistoryChanged);
    assert_eq!(case.read("a.txt"), "two\n");
}

#[test]
fn popping_an_older_stash_leaves_files_alone() {
    let mut case = Case::new();
    case.write("a.txt", "older stash\n");
    git(&case.app, &["stash", "push", "-q"]);
    case.write("b.txt", "newer stash\n");
    git(&case.app, &["stash", "push", "-q"]);
    case.turn(|case| drop(git(&case.app, &["stash", "pop", "-q", "stash@{1}"])));
    refused(&mut case);
    assert_eq!(case.read("a.txt"), "older stash\n");
}

#[test]
fn popping_a_stash_between_two_turns_leaves_files_alone() {
    let mut case = Case::new();
    case.write("a.txt", "stashed\n");
    git(&case.app, &["stash", "push", "-q"]);
    case.turn(|case| case.write("b.txt", "first\n"));
    git(&case.app, &["stash", "pop", "-q"]);
    case.turn(|case| case.write("a.txt", "second\n"));
    let preview = case.preview(0);
    assert!(left_alone(&preview).contains(&"b.txt"), "{preview:?}");
}

#[test]
fn switching_branches_between_two_turns_keeps_the_earlier_one() {
    let mut case = Case::new();
    git(&case.app, &["branch", "old"]);
    commit(&case, "src/lib.rs", "main only\n");
    case.turn(|case| case.write("a.txt", "first\n"));
    git(&case.app, &["switch", "-q", "old"]);
    case.turn(|case| case.write("b.txt", "second\n"));
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("b.txt", Restore, false)]);
    assert_eq!(left_alone(&preview), ["a.txt"]);
}

#[test]
fn an_amend_in_a_later_turn_does_not_block_the_earlier_ones() {
    let mut case = Case::new();
    case.turn(|case| commit(case, "a.txt", "first\n"));
    case.turn(|case| {
        case.write("b.txt", "second\n");
        git(&case.app, &["commit", "-qa", "--amend", "--no-edit"]);
    });
    assert_eq!(left_alone(&case.preview(0)), [""; 0]);
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    assert_eq!(case.read("b.txt"), "one\n");
}

#[test]
fn a_fast_forwarding_cherry_pick_is_not_the_turns_own_commit() {
    let mut case = Case::new();
    side_branch(&case);
    case.turn(|case| drop(git(&case.app, &["cherry-pick", "--ff", "other"])));
    refused(&mut case);
}

#[test]
fn a_new_folder_inside_a_repository_is_still_watched() {
    let mut case = Case::new();
    case.app = case.app.join("pkg");
    case.write("notes.txt", "stashed by the user\n");
    git(&case.app, &["stash", "push", "-qu", "--", "."]);
    case.write("kept.txt", "here\n");
    case.turn(|case| drop(git(&case.app, &["stash", "pop", "-q"])));
    refused(&mut case);
    assert_eq!(case.read("notes.txt"), "stashed by the user\n");
}

#[test]
fn switching_at_the_same_commit_invalidates_a_review_and_blocks_undo() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "agent\n"));
    let plan = case.preview(0).plan;
    git(&case.app, &["switch", "-qc", "other"]);
    refused(&mut case);
    assert!(
        case.store
            .revert(case.workspace(), &case.turns, &plan, |_, _| Ok(()))
            .unwrap_err()
            .contains("Review it again")
    );
    git(&case.app, &["switch", "-q", "main"]);
    case.revert(0);
    git(&case.app, &["switch", "-q", "other"]);
    assert_eq!(case.undo(0).kept[0].reason, KeptReason::HistoryChanged);
    assert_eq!(case.read("a.txt"), "one\n");
}

#[test]
fn conflicting_stash_pop_keeps_the_conflict_even_with_the_stash_still_present() {
    let mut case = Case::new();
    case.write("a.txt", "user\n");
    git(&case.app, &["stash", "push", "-q"]);
    commit(&case, "a.txt", "different\n");
    case.turn(|case| {
        let mut pop = Command::new("git");
        for key in crate::git::SCRUBBED_ENV {
            pop.env_remove(key);
        }
        assert!(
            !pop.current_dir(&case.app)
                .args(["stash", "pop", "-q"])
                .output()
                .unwrap()
                .status
                .success()
        );
    });
    refused(&mut case);
    assert!(case.read("a.txt").contains("user"));
}

#[test]
fn an_unrelated_commit_after_review_requires_another_review() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "agent\n"));
    let plan = case.preview(0).plan;
    commit(&case, "b.txt", "user\n");
    assert!(
        case.store
            .revert(case.workspace(), &case.turns, &plan, |_, _| Ok(()))
            .unwrap_err()
            .contains("Review it again")
    );
    assert_eq!(case.read("a.txt"), "agent\n");
    assert_eq!(case.preview(0).warnings, [RevertWarning::CommitsStay]);
}

#[test]
fn a_fast_forward_after_the_watch_starts_stops_the_write() {
    let mut case = Case::new();
    git(&case.app, &["switch", "-qc", "later"]);
    commit(&case, "b.txt", "published\n");
    git(&case.app, &["switch", "-q", "main"]);
    case.turn(|case| case.write("a.txt", "agent\n"));
    let store = Base::bare(&case.store.repository(&case.project, ""));
    let turn = &case.turns[0];
    let before = turn.parent_commit_id.as_deref().unwrap();
    let after = turn.commit_id.as_deref().unwrap();
    let watch = checkout::Watch::observe(&store, after, &case.app).unwrap();
    assert!(watch.may_write());
    let mut blobs = Blobs::open(store.command(&["cat-file", "--batch"], false)).unwrap();
    let change = changes(&store, after, before).unwrap().remove(0);
    let target = Target::new(&case.app, &change.path).unwrap();
    git(&case.app, &["merge", "--ff-only", "later"]);
    let outcome = target.replace(
        change.before.as_ref(),
        change.after.as_ref(),
        &mut blobs,
        || watch.may_write(),
    );
    assert_eq!(outcome, Err(KeptReason::HistoryChanged));
    assert_eq!(case.read("a.txt"), "agent\n");
    assert_eq!(case.read("b.txt"), "published\n");
}
