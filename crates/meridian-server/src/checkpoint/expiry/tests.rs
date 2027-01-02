use super::{Commit, DAY, KEEP, boundaries, cutoff, owner, parse, write_boundaries};
use chrono::{TimeZone, Utc};
use meridian_core::ids::ThreadId;
use std::collections::{BTreeSet, HashMap, HashSet};

fn chain(times: &[i64]) -> HashMap<String, Commit> {
    let lines = times
        .iter()
        .enumerate()
        .map(|(index, at)| match index {
            0 => format!("c0 {at} "),
            _ => format!("c{index} {at} c{}", index - 1),
        })
        .collect::<Vec<_>>();
    parse(&lines.join("\n"))
}

fn cut(commits: &HashMap<String, Commit>, tips: &[&str], at: i64) -> Vec<String> {
    cut_keeping(commits, tips, at, &[])
}

fn cut_keeping(
    commits: &HashMap<String, Commit>,
    tips: &[&str],
    at: i64,
    wanted: &[&str],
) -> Vec<String> {
    let wanted = wanted.iter().copied().collect::<HashSet<_>>();
    boundaries(tips.iter().copied(), commits, at, &wanted)
        .into_iter()
        .collect()
}

#[test]
fn history_ends_at_the_first_commit_older_than_the_cutoff() {
    let commits = chain(&[1, 2, 3, 10, 11]);
    assert_eq!(cut(&commits, &["c4"], 10), ["c2"]);
    assert_eq!(cut(&commits, &["c4"], 11), ["c3"]);
}

#[test]
fn the_latest_turn_keeps_its_starting_point_however_old_it_is() {
    let commits = chain(&[1, 2, 3, 4]);
    assert_eq!(cut(&commits, &["c3"], 100), ["c2"]);
    assert_eq!(cut(&commits, &["c3"], i64::MAX), ["c2"]);
}

#[test]
fn nothing_is_cut_from_a_history_that_is_recent_or_short() {
    assert!(cut(&chain(&[10, 11, 12]), &["c2"], 5).is_empty());
    assert!(cut(&chain(&[1]), &["c0"], 100).is_empty());
    assert!(cut(&chain(&[1, 2]), &["c1"], 100).is_empty());
    assert!(cut(&chain(&[1, 2]), &["unknown"], 100).is_empty());
}

#[test]
fn a_commit_another_ref_still_reads_past_is_not_a_boundary() {
    let commits = chain(&[1, 2, 3, 4, 50, 51]);
    assert_eq!(cut(&commits, &["c5"], 10), ["c3"]);
    assert_eq!(cut(&commits, &["c3"], 10), ["c2"]);
    assert_eq!(cut(&commits, &["c5", "c3"], 10), ["c2"]);
}

#[test]
fn nothing_is_cut_above_a_commit_that_is_still_wanted() {
    let commits = chain(&[1, 2, 3, 4, 5]);
    assert_eq!(cut_keeping(&commits, &["c4"], 100, &["c1"]), ["c1"]);
    assert_eq!(cut_keeping(&commits, &["c4"], 100, &["c2", "c3"]), ["c2"]);
    assert_eq!(cut_keeping(&commits, &["c4"], 100, &["c4"]), ["c3"]);
    assert_eq!(cut_keeping(&commits, &["c4"], 100, &["elsewhere"]), ["c3"]);
    assert!(cut_keeping(&commits, &["c4"], 100, &["c0"]).is_empty());
}

#[test]
fn the_cutoff_moves_once_a_day() {
    let morning = Utc.with_ymd_and_hms(2026, 3, 10, 0, 0, 0).unwrap();
    let night = Utc.with_ymd_and_hms(2026, 3, 10, 23, 59, 59).unwrap();
    assert_eq!(cutoff(morning, KEEP), cutoff(night, KEEP));
    assert_eq!(cutoff(morning, KEEP), morning.timestamp() - 30 * DAY);
}

#[test]
fn only_refs_that_name_a_thread_have_an_owner() {
    let thread = ThreadId::new();
    let id = thread.as_str();
    let own = format!("refs/heads/thread-{id}");
    let elsewhere = format!("refs/elsewhere/{id}/0123456789abcdef");
    assert_eq!(owner(&own), Some(thread.clone()));
    assert_eq!(owner(&elsewhere), Some(thread));
    assert_eq!(owner("refs/heads/main"), None);
    assert_eq!(owner("refs/heads/thread-unknown"), None);
    assert_eq!(owner("refs/elsewhere/"), None);
}

#[test]
fn the_shallow_file_lists_one_boundary_per_line_and_goes_when_none_remain() {
    let repo = tempfile::tempdir().unwrap();
    let listed = repo.path().join("shallow");
    let ids = BTreeSet::from(["b".repeat(40), "a".repeat(40)]);
    write_boundaries(&listed, &ids).unwrap();
    assert_eq!(
        std::fs::read_to_string(&listed).unwrap(),
        format!("{}\n{}\n", "a".repeat(40), "b".repeat(40))
    );
    write_boundaries(&listed, &BTreeSet::new()).unwrap();
    assert!(!listed.exists());
    write_boundaries(&listed, &BTreeSet::new()).unwrap();
}
