use super::*;
use chrono::Days;

fn three_turns() -> Case {
    let mut case = Case::new();
    for text in ["two\n", "three\n", "four\n"] {
        case.turn(|case| case.write("a.txt", text));
    }
    case
}

fn expire_in(case: &Case, days: u64) {
    case.store.expire(Utc::now() + Days::new(days)).unwrap();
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
