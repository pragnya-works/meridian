use super::super::super::testing::write_file;
use super::*;
use meridian_core::revert::{KeptReason, RevertWarning};
use std::cell::Cell;

#[test]
fn a_worktree_pointed_elsewhere_after_the_watch_starts_is_not_written() {
    let mut case = linked_worktree(tempfile::tempdir().unwrap(), "");
    case.turn(|case| case.write("a.txt", "agent\n"));
    let store = Base::bare(&case.store.repository(&case.project, ""));
    let after = case.turns[0].commit_id.as_deref().unwrap();
    let watch = checkout::Watch::observe(&store, after, &case.app).unwrap();
    assert!(watch.may_write());
    let elsewhere = case.home.join("elsewhere");
    git(&case.home, &["init", "-q", elsewhere.to_str().unwrap()]);
    let pointer = format!("gitdir: {}\n", elsewhere.join(".git").display());
    case.write(".git", pointer);
    assert!(!watch.may_write());
}

#[test]
fn a_history_change_after_the_new_content_is_staged_is_reported_as_one() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "agent\n"));
    let store = Base::bare(&case.store.repository(&case.project, ""));
    let turn = &case.turns[0];
    let before = turn.parent_commit_id.as_deref().unwrap();
    let after = turn.commit_id.as_deref().unwrap();
    let mut blobs = Blobs::open(store.command(&["cat-file", "--batch"], false)).unwrap();
    let change = changes(&store, after, before).unwrap().remove(0);
    let target = Target::new(&case.app, &change.path).unwrap();
    let asked = Cell::new(0);
    let outcome = target.replace(
        change.before.as_ref(),
        change.after.as_ref(),
        &mut blobs,
        || asked.replace(asked.get() + 1) == 0,
    );
    assert_eq!(outcome, Err(KeptReason::HistoryChanged));
    assert_eq!(case.read("a.txt"), "agent\n");
    let names = std::fs::read_dir(&case.app).unwrap().flatten();
    let scratch = names
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".meridian"))
        .count();
    assert_eq!(scratch, 0);
}

fn scratch_for_the_revert(case: &Case) -> PathBuf {
    let store = Base::bare(&case.store.repository(&case.project, ""));
    let turn = &case.turns[0];
    let before = turn.parent_commit_id.as_deref().unwrap();
    let after = turn.commit_id.as_deref().unwrap();
    let change = changes(&store, after, before).unwrap().remove(0);
    let target = Target::new(&case.app, &change.path).unwrap();
    target.scratch(change.after.as_ref().unwrap())
}

#[test]
fn a_scratch_file_left_by_a_cut_off_revert_is_cleared_by_the_next() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "agent\n"));
    let scratch = scratch_for_the_revert(&case);
    std::fs::write(&scratch, "on").unwrap();
    assert_eq!(case.revert(0).files, ["a.txt"]);
    assert_eq!(case.read("a.txt"), "one\n");
    assert!(!scratch.exists());
}

#[test]
fn a_file_that_only_has_the_scratch_name_is_left_as_it_was() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "agent\n"));
    let scratch = scratch_for_the_revert(&case);
    std::fs::write(&scratch, "the user's own\n").unwrap();
    let applied = case.revert(0);
    assert_eq!(applied.files, [] as [&str; 0]);
    assert!(matches!(applied.kept[0].reason, KeptReason::Failed { .. }));
    assert_eq!(case.read("a.txt"), "agent\n");
    assert_eq!(
        std::fs::read_to_string(&scratch).unwrap(),
        "the user's own\n"
    );
}

#[test]
fn an_index_refreshed_elsewhere_does_not_stop_the_revert() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "agent\n"));
    let store = Base::bare(&case.store.repository(&case.project, ""));
    let after = case.turns[0].commit_id.as_deref().unwrap();
    let watch = checkout::Watch::observe(&store, after, &case.app).unwrap();
    case.write("c.txt", "staged elsewhere\n");
    git(&case.app, &["add", "c.txt"]);
    assert!(watch.may_write());
}

#[test]
fn a_revert_made_before_snapshots_kept_records_can_still_be_undone() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "agent\n"));
    case.revert(0);
    let mut revert = case.turns[0].revert.clone().unwrap();
    for snapshot in &mut revert.repositories {
        let store = Base::bare(&case.store.repository(&case.project, &snapshot.key));
        for id in [&mut snapshot.before, &mut snapshot.after] {
            let tree = format!("{id}^{{tree}}");
            *id = store
                .git_stdout(&["commit-tree", &tree, "-m", "no record"], false)
                .unwrap();
        }
    }
    case.turns[0].revert = Some(revert);
    assert_eq!(case.undo(0).files, ["a.txt"]);
    assert_eq!(case.read("a.txt"), "agent\n");
}

#[test]
fn a_squash_merge_during_a_turn_leaves_the_files_alone() {
    let mut case = Case::new();
    git(&case.app, &["switch", "-qc", "side"]);
    case.write("b.txt", "side\n");
    git(&case.app, &["commit", "-qam", "side"]);
    git(&case.app, &["switch", "-q", "main"]);
    case.turn(|case| {
        git(&case.app, &["merge", "-q", "--squash", "side"]);
    });
    let preview = case.preview(0);
    assert_eq!(files(&preview), []);
    assert_eq!(preview.kept[0].reason, KeptReason::HistoryChanged);
}

#[test]
fn committing_after_git_init_says_the_commit_stays() {
    let mut case = Case::plain();
    case.turn(|case| {
        case.write("a.txt", "agent\n");
        git(&case.app, &["init", "-q", "-b", "main"]);
        git(&case.app, &["add", "."]);
        git(&case.app, &["commit", "-qm", "agent"]);
    });
    let warnings = case.preview(0).warnings;
    assert!(
        warnings.contains(&RevertWarning::CommitsStay),
        "{warnings:?}"
    );
}

#[test]
fn an_ignored_file_stays_ignored_when_the_folder_is_inside_a_repository() {
    let mut case = Case::plain();
    for path in ["a.txt", "b.txt", "src/lib.rs"] {
        case.remove(path);
    }
    case.write("secret.env", "mine\n");
    write_file(&case.home, ".gitignore", "*.env\n");
    git(&case.home, &["init", "-q", "-b", "main"]);
    case.turn(|case| case.write("secret.env", "changed\n"));
    assert_eq!(files(&case.preview(0)), []);
}

#[test]
fn a_turn_with_no_changes_in_the_range_adds_no_warning() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "agent\n"));
    case.turn(|_| {});
    case.turn(|case| case.write("b.txt", "agent\n"));
    assert_eq!(case.preview(1).warnings, []);
    assert_eq!(case.revert(1).files, ["b.txt"]);
}
