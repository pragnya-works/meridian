use super::{Site, Work};
use crate::checkpoint::elsewhere::owner_git;
use crate::checkpoint::files::Blobs;
use crate::checkpoint::history::{Head, Record, Unrecorded};
use crate::checkpoint::staging::Base;
use meridian_core::revert::{KeptReason, RevertWarning};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) struct Guard {
    pub(super) now: Option<Head>,
    sensitive: bool,
    blocked_through: Option<usize>,
    unrecorded: BTreeMap<String, Option<Unrecorded>>,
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
            if position == 0
                && next.is_some()
                && next.as_ref().and_then(|head| head.commit.as_ref())
                    != now.as_ref().and_then(|now| now.commit.as_ref())
            {
                warnings.insert(RevertWarning::CommitsStay);
            }
            unrecorded.insert(
                turn.before.clone(),
                started.and_then(|start| start.unrecorded),
            );
        }
        let sensitive = folder.join(".git/HEAD").is_file()
            && matches!(folder.join(".git/head").try_exists(), Ok(false));
        Ok(Self {
            now,
            sensitive,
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
                .is_some_and(|unrecorded| unrecorded.covers(file, self.sensitive));
        present_before.then_some(KeptReason::PresentBefore)
    }
}

pub(super) enum Checkout {
    Plain,
    Watching(std::path::PathBuf, Vec<u8>),
    Changed,
}

impl Checkout {
    pub(super) fn observe(store: &Base, commit: &str, folder: &Path) -> Result<Self, String> {
        let Some(then) = store.record(commit)?.and_then(|record| record.head) else {
            return Ok(Self::Plain);
        };
        let Some(dir) = owner_git(folder, &["rev-parse", "--absolute-git-dir"]) else {
            return Ok(Self::Changed);
        };
        let dir = Path::new(
            std::str::from_utf8(&dir)
                .map_err(|e| e.to_string())?
                .trim_end_matches('\n'),
        )
        .to_owned();
        let head = std::fs::read(dir.join("HEAD")).map_err(|e| e.to_string())?;
        if Head::read(folder).is_some_and(|now| now.continues(folder, &then)) {
            Ok(Self::Watching(dir, head))
        } else {
            Ok(Self::Changed)
        }
    }

    pub(super) fn may_write(&self) -> bool {
        match self {
            Self::Plain => true,
            Self::Changed => false,
            Self::Watching(dir, head) => {
                matches!(dir.join("index.lock").try_exists(), Ok(false))
                    && std::fs::read(dir.join("HEAD")).is_ok_and(|now| now == *head)
            }
        }
    }
}
