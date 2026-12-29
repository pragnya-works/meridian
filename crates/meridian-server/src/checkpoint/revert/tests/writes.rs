use super::*;
use crate::checkpoint::stable_key;
use meridian_core::revert::KeptReason;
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

#[test]
fn a_scratch_file_left_by_a_cut_off_revert_is_cleared_by_the_next() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "agent\n"));
    let name = format!(".meridian-revert-{}", stable_key("a.txt"));
    case.write(&name, "half written");
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    assert!(!case.exists(&name));
}
