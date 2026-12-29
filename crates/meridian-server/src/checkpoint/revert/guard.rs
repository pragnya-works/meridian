use super::{Change, Site, Work};
use crate::checkpoint::files::{Blobs, Target};
use crate::checkpoint::history::{Head, Unrecorded};
use crate::checkpoint::staging::Base;
use meridian_core::revert::{KeptReason, RevertWarning};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) struct Guard {
    blocked_through: Option<usize>,
    unrecorded: BTreeMap<String, Option<Unrecorded>>,
}

impl Guard {
    pub(super) fn of(
        store: &Base,
        site: &Site,
        work: &Work,
        warnings: &mut BTreeSet<RevertWarning>,
    ) -> Self {
        let folder = &site.base.workspace;
        let now = Head::read(folder);
        let turns = work
            .turns
            .iter()
            .map(|turn| (turn, store.record(&turn.before), store.record(&turn.after)))
            .collect::<Vec<_>>();
        let mut blocked_through = None;
        let mut unrecorded = BTreeMap::new();
        for (position, (turn, started, ended)) in turns.iter().enumerate() {
            if let Some(ended) = ended {
                if ended.shared {
                    warnings.insert(RevertWarning::SharedFolder);
                }
                if ended.interrupted {
                    warnings.insert(RevertWarning::Interrupted);
                }
                let followed =
                    ended
                        .head
                        .as_ref()
                        .is_none_or(|then| match turns.get(position + 1) {
                            Some((_, next, _)) => next
                                .as_ref()
                                .and_then(|next| next.head.as_ref())
                                .is_none_or(|next| next.continues(folder, then)),
                            None => stands_on(folder, now.as_ref(), then),
                        });
                if ended.moved || !followed {
                    blocked_through = Some(turn.index);
                }
            }
            if started
                .as_ref()
                .is_none_or(|started| started.unrecorded.is_none())
            {
                warnings.insert(RevertWarning::Unchecked);
            }
            let started_at = started
                .as_ref()
                .and_then(|started| started.head.as_ref())
                .and_then(|head| head.commit.as_ref());
            if position == 0
                && started_at.is_some()
                && started_at != now.as_ref().and_then(|now| now.commit.as_ref())
            {
                warnings.insert(RevertWarning::CommitsStay);
            }
            unrecorded.insert(
                turn.before.clone(),
                started
                    .as_ref()
                    .and_then(|started| started.unrecorded.clone()),
            );
        }
        Self {
            blocked_through,
            unrecorded,
        }
    }

    pub(super) fn refuses(
        &self,
        file: &[u8],
        since: usize,
        before: &str,
        creates_nothing: bool,
    ) -> Option<KeptReason> {
        if self.blocked_through.is_some_and(|turn| since <= turn) {
            return Some(KeptReason::HistoryChanged);
        }
        let present_before = creates_nothing
            && self
                .unrecorded
                .get(before)
                .and_then(Option::as_ref)
                .is_some_and(|unrecorded| unrecorded.covers(file));
        present_before.then_some(KeptReason::PresentBefore)
    }
}

pub(super) fn may_write(store: &Base, commit: &str, folder: &Path) -> bool {
    store
        .record(commit)
        .and_then(|record| record.head)
        .is_none_or(|then| stands_on(folder, Head::read(folder).as_ref(), &then))
}

pub(super) fn holds_already(root: &Path, change: &Change, blobs: &mut Blobs) -> bool {
    Target::new(root, &change.path)
        .is_some_and(|target| target.holds(change.after.as_ref(), blobs) == Ok(true))
}

fn stands_on(folder: &Path, now: Option<&Head>, then: &Head) -> bool {
    now.is_some_and(|now| !now.unfinished && now.continues(folder, then))
}
