use super::{ROOT, at, edit, listed, snapshot, tool};
use crate::file_inspector::changes::TurnChanges;
use crate::file_inspector::changes::collect::collect;
use meridian_core::domain::{ThreadState, TurnItemStatus};
use meridian_core::ids::RunId;
use meridian_core::revert::{FileRevert, KeptFile, KeptReason, RevertStatus};
use std::path::Path;

const ONE_LINE: &str = "@@ -0,0 +1 @@\n+one\n";

fn patch(path: &str) -> String {
    format!("diff --git a/{path} b/{path}\n--- /dev/null\n+++ b/{path}\n{ONE_LINE}")
}

fn reverted(status: RevertStatus, kept: &[&str]) -> TurnChanges {
    let (first, second) = (RunId::new(), RunId::new());
    let mut start = snapshot(
        &second,
        4,
        &format!("{}{}", patch("again.rs"), patch("new.rs")),
        &[("again.rs", 1, 0), ("new.rs", 1, 0)],
    );
    let kept = kept.iter().map(|path| KeptFile {
        path: (*path).to_owned(),
        reason: KeptReason::ChangedSince,
    });
    start.revert = Some(FileRevert {
        status,
        plan: "plan".to_owned(),
        repositories: vec![],
        files: vec![],
        kept: kept.collect(),
        error: None,
        requested_at: at(5),
        updated_at: at(5),
    });
    let reported = |path: &str| {
        let payload = edit(&format!("{ROOT}/{path}"), ONE_LINE);
        tool(&second, 3, TurnItemStatus::Completed, payload)
    };
    let state = ThreadState {
        turn_items: vec![reported("new.rs"), reported("ignored.rs")],
        checkpoints: vec![
            snapshot(&first, 2, &patch("again.rs"), &[("again.rs", 1, 0)]),
            start,
        ],
        ..ThreadState::default()
    };
    collect(&state, Some(Path::new(ROOT)))
}

#[test]
fn a_reverted_turn_leaves_the_list_and_earlier_and_unrecorded_changes_stay() {
    let turn = reverted(RevertStatus::Reverted, &[]);
    assert_eq!(listed(&turn), [("again.rs", 1, 0), ("ignored.rs", 1, 0)]);
    assert_eq!(turn.files["again.rs"].len(), 1);
    assert!(turn.taken_back.iter().eq(["new.rs"]));
}

#[test]
fn a_file_the_revert_left_alone_stays_listed() {
    let turn = reverted(RevertStatus::Reverted, &["new.rs"]);
    assert_eq!(turn.files["new.rs"].len(), 2);
    assert!(turn.taken_back.is_empty());
}

#[test]
fn an_undone_or_failed_revert_takes_nothing_from_the_list() {
    for status in [RevertStatus::Undone, RevertStatus::Failed] {
        let turn = reverted(status, &[]);
        assert_eq!(turn.files["again.rs"].len(), 2);
        assert_eq!(turn.files["new.rs"].len(), 2);
        assert!(turn.taken_back.is_empty());
    }
}
