use super::*;
use chrono::Days;
use std::collections::HashSet;

fn three_turns() -> Case {
    let mut case = Case::new();
    for text in ["two\n", "three\n", "four\n"] {
        case.turn(|case| case.write("a.txt", text));
    }
    case
}

fn expire_in(case: &Case, days: u64) {
    let live = HashSet::from([case.thread.clone()]);
    let now = Utc::now() + Days::new(days);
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
    case.store.expire(Utc::now(), &HashSet::new()).unwrap();
    assert_eq!(files(&case.preview(0)), [("a.txt", Restore, false)]);
    let later = Utc::now() + Days::new(31);
    case.store.expire(later, &HashSet::new()).unwrap();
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
