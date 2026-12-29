use super::{Checkpoint, Message, Run, RuntimeRequest, ThreadState, TurnItem};
use crate::ids::{CheckpointId, CommandId, RunId};
use crate::orchestration::{Record, find, put};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRewind {
    pub id: CommandId,
    pub run_id: RunId,
    pub phase: RewindPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_before: Option<super::ThreadTitleState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<CheckpointId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<Box<ThreadRewind>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RewindPhase {
    RevertingFiles,
    Rewound,
    RestoringFiles,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rewound {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<Run>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turn_items: Vec<TurnItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_requests: Vec<RuntimeRequest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkpoints: Vec<Checkpoint>,
}

impl Rewound {
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    fn holds(&self, run_id: Option<&RunId>) -> bool {
        run_id.is_some_and(|id| find(&self.runs, id.as_str()).is_some())
    }
}

macro_rules! put_by_run {
    ($($name:ident => $list:ident: $record:ty, $run:expr;)*) => {$(
        pub(crate) fn $name(&mut self, record: &$record) {
            let run_of: fn(&$record) -> Option<&RunId> = $run;
            if self.rewound.holds(run_of(record)) {
                put(&mut self.rewound.$list, record);
            } else {
                put(&mut self.$list, record);
            }
        }
    )*};
}

impl ThreadState {
    put_by_run! {
        put_message => messages: Message, |message| message.run_id.as_ref();
        put_item => turn_items: TurnItem, |item| item.run_id.as_ref();
        put_request => runtime_requests: RuntimeRequest, |request| request.run_id.as_ref();
        put_checkpoint => checkpoints: Checkpoint, |checkpoint| Some(&checkpoint.run_id);
    }

    pub(crate) fn put_run(&mut self, run: &Run) {
        let was_hidden = find(&self.rewound.runs, run.id.as_str()).is_some();
        if was_hidden {
            put(&mut self.rewound.runs, run);
        } else {
            put(&mut self.runs, run);
        }
        if run.rewound_by().is_some() != was_hidden {
            self.settle_rewound();
        }
    }

    pub fn settle_rewound(&mut self) {
        let hidden = self
            .every_run()
            .filter(|run| run.rewound_by().is_some())
            .map(|run| run.id.clone())
            .collect::<HashSet<_>>();
        let covers = |run: Option<&RunId>| run.is_some_and(|run| hidden.contains(run));
        let rewound = &mut self.rewound;
        regroup(&mut self.runs, &mut rewound.runs, |run| {
            covers(Some(&run.id))
        });
        regroup(&mut self.messages, &mut rewound.messages, |message| {
            covers(message.run_id.as_ref())
        });
        regroup(&mut self.turn_items, &mut rewound.turn_items, |item| {
            covers(item.run_id.as_ref())
        });
        regroup(
            &mut self.runtime_requests,
            &mut rewound.runtime_requests,
            |request| covers(request.run_id.as_ref()),
        );
        regroup(
            &mut self.checkpoints,
            &mut rewound.checkpoints,
            |checkpoint| covers(Some(&checkpoint.run_id)),
        );
    }

    pub fn without_rewound(mut self) -> Self {
        self.rewound = Rewound::default();
        self
    }

    pub fn every_run(&self) -> impl Iterator<Item = &Run> + Clone {
        self.runs.iter().chain(&self.rewound.runs)
    }

    pub fn every_message(&self) -> impl Iterator<Item = &Message> {
        self.messages.iter().chain(&self.rewound.messages)
    }

    pub fn every_turn_item(&self) -> impl Iterator<Item = &TurnItem> + Clone {
        self.turn_items.iter().chain(&self.rewound.turn_items)
    }

    pub fn every_checkpoint(&self) -> impl Iterator<Item = &Checkpoint> + Clone {
        self.checkpoints.iter().chain(&self.rewound.checkpoints)
    }

    pub fn is_rewinding(&self) -> bool {
        self.thread
            .as_ref()
            .and_then(|thread| thread.rewind.as_ref())
            .is_some_and(|rewind| rewind.phase != RewindPhase::Rewound)
    }

    pub fn rewind_start(&self, run_id: &RunId) -> Option<&Run> {
        let run = find(&self.runs, run_id.as_str())?;
        match run.steered_into() {
            Some(target) => find(&self.runs, target),
            None => Some(run),
        }
    }

    pub fn runs_from<'a>(&'a self, start: &'a Run) -> impl Iterator<Item = &'a Run> {
        let earlier = self
            .runs
            .iter()
            .filter(|run| run.ordinal < start.ordinal)
            .map(|run| run.id.as_str())
            .collect::<HashSet<_>>();
        self.runs
            .iter()
            .filter(move |run| !earlier.contains(run.steered_into().unwrap_or(run.id.as_str())))
    }

    pub fn rewind_files_start(&self, run_id: &RunId) -> Option<&Checkpoint> {
        let start = self.rewind_start(run_id)?;
        let checkpoints = self
            .every_checkpoint()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|entry| (&entry.run_id, entry))
            .collect::<std::collections::HashMap<_, _>>();
        let since = self
            .every_run()
            .filter(|run| run.ordinal >= start.ordinal && run.steered_into().is_none());
        let mut shown = Vec::new();
        let mut changed = Vec::new();
        for run in since {
            if run.is_inherited() {
                return None;
            }
            let Some(&entry) = checkpoints.get(&run.id) else {
                if run.started_at.is_some() {
                    return None;
                }
                continue;
            };
            if entry.status != super::CheckpointStatus::Completed {
                return None;
            }
            let visible = find(&self.checkpoints, entry.id.as_str()).is_some();
            if visible {
                shown.push(entry);
            }
            if entry.files.is_empty() || self.reverted_by(entry).is_some() {
                continue;
            }
            if !entry.can_revert() {
                return None;
            }
            changed.push((entry, visible));
        }
        let (first, visible) = changed.into_iter().min_by_key(|(entry, _)| entry.ordinal)?;
        if visible {
            return Some(first);
        }
        shown.into_iter().min_by_key(|entry| entry.ordinal)
    }

    pub fn can_revert_from(&self, start: &Checkpoint) -> bool {
        start.status == super::CheckpointStatus::Completed
            && self
                .every_checkpoint()
                .filter(|entry| entry.ordinal >= start.ordinal)
                .any(Checkpoint::can_revert)
    }
}

fn regroup<T: Record>(shown: &mut Vec<T>, hidden: &mut Vec<T>, is_hidden: impl Fn(&T) -> bool) {
    carry(shown, hidden, &is_hidden);
    carry(hidden, shown, |record| !is_hidden(record));
}

fn carry<T: Record>(from: &mut Vec<T>, to: &mut Vec<T>, leaves: impl Fn(&T) -> bool) {
    if !from.iter().any(&leaves) {
        return;
    }
    let (moved, kept): (Vec<_>, Vec<_>) = std::mem::take(from)
        .into_iter()
        .partition(|record| leaves(record));
    *from = kept;
    to.extend(moved);
    to.sort_by(|left, right| left.place().cmp(&right.place()));
}
