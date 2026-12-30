use super::*;
use chrono::Days;
use meridian_core::domain::ThreadState;
use std::collections::HashMap;

fn three_turns() -> Case {
    let mut case = Case::new();
    for text in ["two\n", "three\n", "four\n"] {
        case.turn(|case| case.write("a.txt", text));
    }
    case
}

fn expire_in(case: &Case, days: u64) {
    let state = ThreadState {
        checkpoints: case.turns.clone(),
        ..ThreadState::default()
    };
    let live = HashMap::from([(case.thread.clone(), state.kept_snapshots())]);
    let now = Utc::now() + Days::new(days) + chrono::TimeDelta::hours(2);
    case.store.expire(now, &live).unwrap();
}

fn refusal(case: &Case, from: usize) -> String {
    case.store
        .preview_revert(case.workspace(), &case.turns[from..])
        .unwrap_err()
}

#[test]
fn snapshots_are_kept_for_thirty_days() {
    let case = three_turns();
    expire_in(&case, 29);
    assert_eq!(files(&case.preview(0)), [("a.txt", Restore, false)]);
}

#[test]
fn old_turns_lose_their_snapshots_and_the_latest_keeps_them() {
    let mut case = three_turns();
    expire_in(&case, 31);
    for from in [0, 1] {
        let refused = refusal(&case, from);
        assert!(refused.contains("snapshots"), "{refused}");
    }
    assert_eq!(case.revert(2).files, ["a.txt"]);
    assert_eq!(case.read("a.txt"), "three\n");
    case.undo(2);
    assert_eq!(case.read("a.txt"), "four\n");
}

#[test]
fn turns_go_on_being_recorded_after_old_ones_expire() {
    let mut case = three_turns();
    case.write("b.txt", "seen only by a review\n");
    case.preview(2);
    expire_in(&case, 31);
    expire_in(&case, 31);
    case.turn(|case| case.write("a.txt", "five\n"));
    assert_eq!(case.turns.last().unwrap().error, None);
    assert_eq!(files(&case.preview(3)), [("a.txt", Restore, false)]);
    case.revert(3);
    assert_eq!(case.read("a.txt"), "four\n");
    assert_eq!(case.read("b.txt"), "seen only by a review\n");
}

#[test]
fn over_the_size_limit_only_the_latest_turn_keeps_its_snapshots() {
    let mut case = three_turns();
    case.store.limits.stored_bytes = 1;
    expire_in(&case, 0);
    expire_in(&case, 0);
    let refused = refusal(&case, 1);
    assert!(refused.contains("snapshots"), "{refused}");
    assert_eq!(files(&case.preview(2)), [("a.txt", Restore, false)]);
}

#[test]
fn packing_comes_before_dropping_history_to_get_under_the_limit() {
    let mut case = Case::new();
    let mut seed = 1_u32;
    let noise = std::iter::repeat_with(|| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 16) as u8
    })
    .take(200_000)
    .collect::<Vec<_>>();
    for end in [b"1", b"2", b"3"] {
        case.turn(|case| case.write("big.bin", [&noise[..], end].concat()));
    }
    case.store.limits.stored_bytes = 450_000;
    expire_in(&case, 0);
    assert_eq!(files(&case.preview(0)), [("big.bin", Delete, false)]);
}

#[test]
fn a_thread_that_no_longer_exists_keeps_nothing_after_thirty_days() {
    let case = three_turns();
    let project = case.home.join("data").join(case.project.as_str());
    case.store.expire(Utc::now(), &HashMap::new()).unwrap();
    assert_eq!(files(&case.preview(0)), [("a.txt", Restore, false)]);
    let later = Utc::now() + Days::new(31);
    case.store.expire(later, &HashMap::new()).unwrap();
    assert!(!project.exists());
    let refused = refusal(&case, 2);
    assert!(refused.contains("snapshots"), "{refused}");
}

#[test]
fn an_undo_whose_snapshots_expired_says_so_and_writes_nothing() {
    let mut case = three_turns();
    case.revert(2);
    case.turn(|case| case.write("b.txt", "two\n"));
    expire_in(&case, 31);
    let revert = case.turns[2].revert.clone().unwrap();
    let refused = case
        .store
        .undo_revert(case.workspace(), &case.turns[2], &revert.repositories)
        .unwrap_err();
    assert_eq!(refused, GONE);
    assert_eq!(case.read("a.txt"), "three\n");
}

fn turn_of<'a>(
    case: &'a Case,
    thread: &'a ThreadId,
    run: &'a RunId,
    evidence: &'a Evidence,
) -> Turn<'a> {
    Turn {
        project_id: &case.project,
        workspace_root: case.app.to_str().unwrap(),
        thread_id: thread,
        run_id: run,
        evidence,
        managed_worktrees: None,
    }
}

#[test]
fn turns_that_change_nothing_do_not_cost_the_last_change_its_snapshots() {
    let mut case = three_turns();
    case.turn(|_| {});
    case.turn(|_| {});
    expire_in(&case, 31);
    assert_eq!(files(&case.preview(2)), [("a.txt", Restore, false)]);
    let refused = refusal(&case, 1);
    assert!(refused.contains("snapshots"), "{refused}");
}

#[test]
fn over_the_size_limit_a_turn_that_changes_nothing_costs_the_last_change_nothing() {
    let mut case = three_turns();
    case.turn(|_| {});
    case.store.limits.stored_bytes = 1;
    expire_in(&case, 0);
    assert_eq!(files(&case.preview(2)), [("a.txt", Restore, false)]);
}

#[test]
fn a_turn_still_being_worked_on_costs_the_last_change_nothing() {
    let mut case = three_turns();
    case.store.limits.stored_bytes = 1;
    let (run, evidence) = (RunId::new(), Evidence::default());
    let running = turn_of(&case, &case.thread, &run, &evidence);
    assert_eq!(case.store.capture_baseline(&running).error, None);
    expire_in(&case, 0);
    case.store
        .discard_baseline(&case.project, &case.thread, &run);
    assert_eq!(files(&case.preview(2)), [("a.txt", Restore, false)]);
}

#[test]
fn the_last_change_can_be_undone_and_made_again_however_old_it_is() {
    let mut case = three_turns();
    case.revert(2);
    case.turn(|_| {});
    expire_in(&case, 31);
    case.undo(2);
    assert_eq!(case.read("a.txt"), "four\n");
    case.turn(|_| {});
    expire_in(&case, 31);
    assert_eq!(files(&case.preview(2)), [("a.txt", Restore, false)]);
}

fn a_worktree_made_again() -> Case {
    let mut case = Case::new();
    let side = case.home.join("side");
    let path = side.to_str().unwrap().to_owned();
    git(&case.app, &["worktree", "add", "-q", "-b", "side", &path]);
    case.worked_in(&side);
    case.turn(|case| {
        case.write("a.txt", "two\n");
        write_file(&side, "b.txt", "two\n");
    });
    case.turn(|case| {
        git(&case.app, &["worktree", "remove", "--force", &path]);
    });
    case.turn(|case| {
        git(&case.app, &["worktree", "add", "-q", &path, "side"]);
    });
    assert_eq!(case.turns[0].repositories.len(), 1);
    case
}

fn retired(case: &Case) -> usize {
    let repo = case
        .home
        .join("data")
        .join(case.project.as_str())
        .join("git");
    let dir = repo.to_str().unwrap();
    let listed = ["--git-dir", dir, "for-each-ref", "--format=%(refname)"];
    git(&case.app, &listed)
        .lines()
        .filter(|name| crate::checkpoint::release::is_retired(name))
        .count()
}

#[test]
fn a_repository_made_again_keeps_the_snapshots_of_the_one_before_it() {
    let case = a_worktree_made_again();
    let (other, run, evidence) = (ThreadId::new(), RunId::new(), Evidence::default());
    let elsewhere = turn_of(&case, &other, &run, &evidence);
    case.store.capture_baseline(&elsewhere);
    case.store.capture(&elsewhere);
    case.store
        .delete_thread(&case.project, &other, None)
        .unwrap();
    expire_in(&case, 31);
    assert_eq!(retired(&case), 1);
    assert_eq!(files(&case.preview(0)), [("a.txt", Restore, false)]);
}

#[test]
fn the_snapshots_of_a_repository_made_again_expire_after_a_newer_change() {
    let mut case = a_worktree_made_again();
    case.turn(|case| case.write("a.txt", "three\n"));
    assert_eq!(retired(&case), 1);
    expire_in(&case, 31);
    assert_eq!(retired(&case), 0);
    assert_eq!(files(&case.preview(3)), [("a.txt", Restore, false)]);
}

#[test]
fn a_change_not_yet_recorded_when_expiry_began_keeps_its_snapshots() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    let live = HashMap::from([(case.thread.clone(), Vec::new())]);
    let began = Utc::now() + chrono::TimeDelta::seconds(1);
    case.turn(|_| {});
    case.store.limits.stored_bytes = 1;
    case.store.expire(began, &live).unwrap();
    assert_eq!(files(&case.preview(0)), [("a.txt", Restore, false)]);
}

#[test]
fn a_damaged_store_is_not_reported_as_expired_snapshots() {
    let mut case = Case::new();
    case.turn(|case| case.write("a.txt", "two\n"));
    let after = case.turns[0].commit_id.clone().unwrap();
    let repo = case
        .home
        .join("data")
        .join(case.project.as_str())
        .join("git");
    let tree = format!("{after}^{{tree}}");
    let dir = repo.to_str().unwrap();
    let tree = git(&case.app, &["--git-dir", dir, "rev-parse", &tree]);
    let (folder, object) = tree.trim().split_at(2);
    std::fs::remove_file(repo.join("objects").join(folder).join(object)).unwrap();
    let refused = refusal(&case, 0);
    assert!(refused.contains("diff-tree"), "{refused}");
}
