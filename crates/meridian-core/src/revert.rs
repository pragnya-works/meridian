//! Taking back what turns did to files, from the snapshots around them.
//!
//! A revert starts at one turn and covers every later one. It restores only
//! the files those turns changed, each to how the first of them found it, and
//! records the files it replaced so that it can be undone.

use crate::domain::{Checkpoint, CheckpointStatus, ThreadState};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Paths named to the agent; a revert of a large change only counts the rest.
const NAMED_FILES: usize = 40;

/// One repository's files before and after something changed them, as commits
/// in Meridian's own snapshot store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositorySnapshot {
    /// What the names of its files start with: nothing for the thread's
    /// folder, a relative path for a repository inside it, an absolute path
    /// for one elsewhere.
    pub path: String,
    /// Names its snapshot store. Worktrees of one repository share a store.
    pub key: String,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevertStatus {
    Reverting,
    Reverted,
    /// Nothing was reverted.
    Failed,
    Undoing,
    Undone,
}

impl RevertStatus {
    /// The files are being written.
    pub fn is_running(self) -> bool {
        matches!(self, Self::Reverting | Self::Undoing)
    }

    /// The turns' changes are, or are about to be, out of the files.
    pub fn is_in_effect(self) -> bool {
        matches!(self, Self::Reverting | Self::Reverted | Self::Undoing)
    }
}

/// Why a file was left as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum KeptReason {
    /// Snapshots hold large and unreadable files by size and time only, so
    /// replacing one could not be undone.
    ContentNotRecorded,
    /// No snapshot tells how the file was before, for example in a repository
    /// the turn itself created.
    NotRecorded,
    /// The file is no longer what the revert expected to replace.
    ChangedSince,
    /// The file could not be read or written.
    Failed { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptFile {
    pub path: String,
    #[serde(flatten)]
    pub reason: KeptReason,
}

/// The state of a revert that starts at one turn's snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRevert {
    pub status: RevertStatus,
    /// Identifies the changes the user confirmed. The worker stops if the
    /// files have changed since in a way that alters them.
    pub plan: String,
    /// Every repository with files to replace: as the revert found it, and as
    /// it leaves it. Recorded before the first file is written, so a restart
    /// goes on from here and an undo knows what to put back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<RepositorySnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<KeptFile>,
    /// Why the last revert or undo did not happen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub requested_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum RevertResult {
    /// `files` are as asked for; `kept` were left alone.
    Finished {
        files: Vec<String>,
        kept: Vec<KeptFile>,
    },
    /// No file was touched.
    Failed { message: String },
}

/// What a revert would do to one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileChange {
    /// Goes back to its earlier content.
    Restore,
    /// Comes back; it is not there now.
    Recreate,
    /// Goes away; the turns created it.
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedFile {
    pub path: String,
    pub change: FileChange,
    /// Someone other than the agent changed it since, and that goes too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
}

/// What a revert would do, for the user to confirm.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevertPreview {
    /// Sent back with the request.
    pub plan: String,
    /// How many turns it takes back.
    pub turns: usize,
    pub files: Vec<PlannedFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<KeptFile>,
    /// Turns whose changes were not recorded. What they did stays.
    #[serde(default)]
    pub unrecorded_turns: usize,
}

impl Checkpoint {
    /// Everything this turn changed, repository by repository.
    pub fn snapshots(&self) -> Vec<RepositorySnapshot> {
        let own = self
            .parent_commit_id
            .as_ref()
            .zip(self.commit_id.as_ref())
            .map(|(before, after)| RepositorySnapshot {
                path: String::new(),
                key: String::new(),
                before: before.clone(),
                after: after.clone(),
            });
        own.into_iter()
            .chain(self.repositories.iter().cloned())
            .collect()
    }

    /// Whether the turn has recorded changes to take back.
    pub fn can_revert(&self) -> bool {
        self.status == CheckpointStatus::Completed
            && !self.files.is_empty()
            && (self.parent_commit_id.is_some() || !self.repositories.is_empty())
    }

    fn revert_in_effect(&self) -> Option<&FileRevert> {
        self.revert
            .as_ref()
            .filter(|revert| revert.status.is_in_effect())
    }
}

impl ThreadState {
    /// The revert that took this turn's changes back: its own, or one that
    /// starts at an earlier turn and came after this one.
    pub fn reverted_by(&self, checkpoint: &Checkpoint) -> Option<&Checkpoint> {
        self.checkpoints
            .iter()
            .filter(|start| {
                start.revert_in_effect().is_some_and(|revert| {
                    start.id == checkpoint.id
                        || (start.ordinal < checkpoint.ordinal
                            && revert.requested_at >= checkpoint.created_at)
                })
            })
            .min_by_key(|start| start.ordinal)
    }

    pub fn is_reverting(&self) -> bool {
        self.checkpoints
            .iter()
            .filter_map(|checkpoint| checkpoint.revert.as_ref())
            .any(|revert| revert.status.is_running())
    }
}

/// Tells an agent which of its changes are gone, or back. `since` is when the
/// session last took a turn; without it the agent knows of no revert at all.
pub(crate) fn notice(state: &ThreadState, since: Option<DateTime<Utc>>) -> Option<String> {
    let reverts = || {
        state
            .checkpoints
            .iter()
            .filter_map(|checkpoint| checkpoint.revert.as_ref())
    };
    let new = |at: DateTime<Utc>| since.is_none_or(|since| at > since);
    let gone = reverts()
        .filter(|revert| revert.status == RevertStatus::Reverted && new(revert.requested_at))
        .flat_map(|revert| &revert.files)
        .collect::<BTreeSet<_>>();
    let back = reverts()
        .filter(|revert| {
            revert.status == RevertStatus::Undone
                && !new(revert.requested_at)
                && new(revert.updated_at)
        })
        .flat_map(|revert| &revert.files)
        .filter(|file| !gone.contains(file))
        .collect::<BTreeSet<_>>();
    let mut lines = Vec::new();
    if !gone.is_empty() {
        lines.push(format!(
            "The user took back your changes to these files, which are now as they were before \
             you made them: {}. Do not make those changes again unless asked.",
            named(&gone)
        ));
    }
    if !back.is_empty() {
        lines.push(format!(
            "The user put back your earlier changes to these files: {}.",
            named(&back)
        ));
    }
    if lines.is_empty() {
        return None;
    }
    lines.push("Read these files again before you rely on what you remember of them.".to_owned());
    Some(format!(
        "<meridian-files>\n{}\n</meridian-files>",
        lines.join("\n")
    ))
}

fn named(files: &BTreeSet<&String>) -> String {
    let mut names = files
        .iter()
        .take(NAMED_FILES)
        .map(|file| format!("{file:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    if files.len() > NAMED_FILES {
        names.push_str(&format!(" and {} more", files.len() - NAMED_FILES));
    }
    names
}
