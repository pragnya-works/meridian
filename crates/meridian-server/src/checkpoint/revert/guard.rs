use super::{Site, Work};
use crate::checkpoint::files::Blobs;
use crate::checkpoint::history::{Cover, Head, Record};
use crate::checkpoint::staging::Base;
use meridian_core::revert::{KeptReason, RevertWarning};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Guard {
    pub(super) now: Option<Head>,
    blocked_through: Option<usize>,
    unrecorded: BTreeMap<String, Option<Cover>>,
}

impl Guard {
    pub(super) fn of(
        store: &Base,
        site: &Site,
        work: &Work,
        warnings: &mut BTreeSet<RevertWarning>,
    ) -> Result<Self, String> {
        let folder = &site.base.workspace;
        let now = Head::read(folder);
        let mut batch = Blobs::open(store.command(&["cat-file", "--batch"], false))?;
        let mut read = |id: &str| -> Result<Option<Record>, String> {
            let data = batch.object(id, " commit ")?;
            Record::parse(&String::from_utf8_lossy(&data))
        };
        let sensitive =
            folder.join(".git").exists() && matches!(folder.join(".GIT").try_exists(), Ok(false));
        let mut blocked_through = None;
        let mut unrecorded = BTreeMap::new();
        let mut next = now.clone();
        for (position, turn) in work.turns.iter().enumerate().rev() {
            let started = read(&turn.before)?;
            let ended = read(&turn.after)?;
            if let Some(ended) = ended {
                if ended.shared {
                    warnings.insert(RevertWarning::SharedFolder);
                }
                if ended.interrupted {
                    warnings.insert(RevertWarning::Interrupted);
                }
                let followed = ended.head.as_ref().is_none_or(|then| {
                    next.as_ref()
                        .is_some_and(|next| next.continues(folder, then))
                });
                if blocked_through.is_none() && (ended.moved || !followed) {
                    blocked_through = Some(turn.index);
                }
            }
            if started
                .as_ref()
                .is_none_or(|started| started.unrecorded.is_none())
            {
                warnings.insert(RevertWarning::Unchecked);
            }
            next = started.as_ref().and_then(|start| start.head.clone());
            let began = next.as_ref().and_then(|head| head.commit.as_ref());
            let reached = now.as_ref().and_then(|now| now.commit.as_ref());
            let committed = match (&next, &started) {
                (Some(_), _) => began != reached,
                (None, Some(_)) => reached.is_some(),
                (None, None) => false,
            };
            if position == 0 && committed {
                warnings.insert(RevertWarning::CommitsStay);
            }
            let cover = started.and_then(|start| start.unrecorded);
            unrecorded.insert(
                turn.before.clone(),
                cover.map(|unrecorded| unrecorded.cover(sensitive)),
            );
        }
        Ok(Self {
            now,
            blocked_through,
            unrecorded,
        })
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
                .is_some_and(|unrecorded| unrecorded.holds(file));
        present_before.then_some(KeptReason::PresentBefore)
    }
}
