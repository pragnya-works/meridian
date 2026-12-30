use crate::domain::{Checkpoint, CheckpointStatus, ThreadState};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const NAMED_FILES: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositorySnapshot {
    pub path: String,
    pub key: String,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevertStatus {
    Reverting,
    Reverted,
    Failed,
    Undoing,
    Undone,
}

impl RevertStatus {
    pub fn is_running(self) -> bool {
        matches!(self, Self::Reverting | Self::Undoing)
    }

    pub fn is_in_effect(self) -> bool {
        matches!(self, Self::Reverting | Self::Reverted | Self::Undoing)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum KeptReason {
    ContentNotRecorded,
    NotRecorded,
    ChangedSince,
    HistoryChanged,
    PresentBefore,
    Failed { message: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevertWarning {
    CommitsStay,
    Unchecked,
    SharedFolder,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredKeptFile", into = "StoredKeptFile")]
pub struct KeptFile {
    pub path: String,
    pub reason: KeptReason,
}

#[derive(Serialize, Deserialize)]
struct StoredKeptFile {
    path: String,
    #[serde(flatten)]
    reason: KeptReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protection: Option<Protection>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Protection {
    HistoryChanged,
    PresentBefore,
}

impl From<KeptFile> for StoredKeptFile {
    fn from(file: KeptFile) -> Self {
        let (reason, protection) = match file.reason {
            KeptReason::HistoryChanged => (
                KeptReason::Failed {
                    message: "Git state changed".into(),
                },
                Some(Protection::HistoryChanged),
            ),
            KeptReason::PresentBefore => (
                KeptReason::Failed {
                    message: "Was here before the turn".into(),
                },
                Some(Protection::PresentBefore),
            ),
            reason => (reason, None),
        };
        Self {
            path: file.path,
            reason,
            protection,
        }
    }
}

impl From<StoredKeptFile> for KeptFile {
    fn from(file: StoredKeptFile) -> Self {
        let reason = match file.protection {
            Some(Protection::HistoryChanged) => KeptReason::HistoryChanged,
            Some(Protection::PresentBefore) => KeptReason::PresentBefore,
            None => file.reason,
        };
        Self {
            path: file.path,
            reason,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRevert {
    pub status: RevertStatus,
    pub plan: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<RepositorySnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<KeptFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub requested_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum RevertResult {
    Finished {
        files: Vec<String>,
        kept: Vec<KeptFile>,
    },
    Failed {
        message: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileChange {
    Restore,
    Recreate,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedFile {
    pub path: String,
    pub change: FileChange,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevertPreview {
    pub plan: String,
    pub turns: usize,
    pub files: Vec<PlannedFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<KeptFile>,
    #[serde(default)]
    pub unrecorded_turns: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<RevertWarning>,
}

impl Checkpoint {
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
    pub fn kept_snapshots(&self) -> Vec<String> {
        let latest_change = [&self.checkpoints, &self.rewound.checkpoints]
            .into_iter()
            .find_map(|turns| {
                turns
                    .iter()
                    .filter(|turn| turn.can_revert() && self.reverted_by(turn).is_none())
                    .max_by_key(|turn| turn.ordinal)
            });
        let latest_revert = || {
            self.every_checkpoint()
                .filter_map(|start| Some((start.revert_in_effect()?.requested_at, start)))
                .max_by_key(|(at, _)| *at)
                .map(|(_, start)| start)
        };
        let Some(start) = latest_change.or_else(latest_revert) else {
            return Vec::new();
        };
        self.every_checkpoint()
            .filter(|turn| turn.ordinal >= start.ordinal)
            .flat_map(|turn| {
                let reverted = turn
                    .revert
                    .iter()
                    .flat_map(|revert| revert.repositories.iter().cloned());
                turn.snapshots().into_iter().chain(reverted)
            })
            .map(|snapshot| snapshot.before)
            .collect()
    }

    pub fn reverted_by(&self, checkpoint: &Checkpoint) -> Option<&Checkpoint> {
        self.reverts_over(checkpoint)
            .map(|(start, _)| start)
            .min_by_key(|start| start.ordinal)
    }

    pub fn files_taken_back<'a>(
        &'a self,
        checkpoint: &'a Checkpoint,
    ) -> impl Iterator<Item = &'a str> {
        let paths = checkpoint.files.iter().map(|file| file.path.as_str());
        paths.filter(move |path| self.taking_back(checkpoint, path).next().is_some())
    }

    pub fn taking_back<'a>(
        &'a self,
        checkpoint: &'a Checkpoint,
        path: &'a str,
    ) -> impl Iterator<Item = &'a Checkpoint> {
        self.reverts_over(checkpoint)
            .filter(move |(_, revert)| {
                revert.status != RevertStatus::Reverting
                    && !revert.kept.iter().any(|kept| kept.path == path)
            })
            .map(|(start, _)| start)
    }

    fn reverts_over(
        &self,
        checkpoint: &Checkpoint,
    ) -> impl Iterator<Item = (&Checkpoint, &FileRevert)> {
        self.every_checkpoint().filter_map(move |start| {
            let revert = start.revert_in_effect()?;
            let covers = start.id == checkpoint.id
                || (start.ordinal < checkpoint.ordinal
                    && revert.requested_at >= checkpoint.created_at);
            covers.then_some((start, revert))
        })
    }

    pub fn is_reverting(&self) -> bool {
        self.every_checkpoint()
            .filter_map(|checkpoint| checkpoint.revert.as_ref())
            .any(|revert| revert.status.is_running())
    }
}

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
