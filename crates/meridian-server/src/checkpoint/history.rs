use super::elsewhere::owner_git;
use super::staging::{Base, records};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const TRAILER: &str = "Meridian-Record: ";
const STASH: &str = "refs/stash";
const UNBORN: &str = "0000000000000000000000000000000000000000";
const REFLOG_ENTRIES: &str = "1000";
const LISTED_PATHS: usize = 16 * 1024;
const LISTED_BYTES: usize = 1024 * 1024;
const OWN_ACTIONS: [&str; 6] = [
    "commit: ",
    "commit (amend): ",
    "commit (initial): ",
    "commit (cherry-pick): ",
    "cherry-pick: ",
    "revert: ",
];
const UNFINISHED: [&str; 5] = [
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "rebase-merge",
    "rebase-apply",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Record {
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<Head>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unrecorded: Option<Unrecorded>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Head {
    pub commit: Option<String>,
    pub reflog: Option<String>,
    pub stash: Option<String>,
    pub unfinished: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Unrecorded {
    Paths(Vec<String>),
    TooMany,
}

impl Record {
    pub(super) fn message(&self, subject: &str) -> Result<String, String> {
        let record = serde_json::to_string(self).map_err(|error| error.to_string())?;
        Ok(format!("{subject}\n\n{TRAILER}{record}\n"))
    }

    fn parse(commit: &str) -> Option<Self> {
        let record = commit
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix(TRAILER))?;
        serde_json::from_str(record).ok()
    }
}

impl Base {
    pub(super) fn record(&self, commit: &str) -> Option<Record> {
        let commit = self
            .git_bytes(&["cat-file", "commit", commit], None, false)
            .ok()?;
        Record::parse(&String::from_utf8_lossy(&commit))
    }
}

impl Head {
    pub(super) fn read(folder: &Path) -> Option<Self> {
        let checkout = ["rev-parse", "--is-inside-work-tree", "--absolute-git-dir"];
        let checkout = line(folder, &checkout)?;
        let (inside, git_dir) = checkout.split_once('\n')?;
        if inside != "true" {
            return None;
        }
        let tracked = || line(folder, &["rev-parse", "--verify", "-q", "HEAD:./"]).is_some();
        if !folder.join(".git").exists() && !tracked() {
            return None;
        }
        let refs = line(folder, &["show-ref", "--head", STASH]).unwrap_or_default();
        let named = |name: &str| {
            refs.lines()
                .filter_map(|line| line.split_once(' '))
                .find(|(_, reference)| *reference == name)
                .map(|(commit, _)| commit.to_owned())
        };
        let git_dir = PathBuf::from(git_dir);
        Some(Self {
            commit: named("HEAD"),
            reflog: reflog(folder, "HEAD", "1").into_iter().next(),
            stash: named(STASH),
            unfinished: UNFINISHED.iter().any(|name| git_dir.join(name).exists()),
        })
    }

    pub(super) fn moved(&self, folder: &Path) -> bool {
        let Some(now) = Self::read(folder) else {
            return true;
        };
        if now.unfinished || self.stash_taken(folder, &now) {
            return true;
        }
        if now.commit == self.commit {
            return false;
        }
        let commit = now.commit.as_deref().unwrap_or(UNBORN);
        !self.made_since(folder).contains(commit)
    }

    pub(super) fn contains(&self, folder: &Path, then: &Self) -> bool {
        !self.unfinished
            && then.commit.as_ref().is_none_or(|commit| {
                self.commit.is_some()
                    && owner_git(folder, &["merge-base", "--is-ancestor", commit, "HEAD"]).is_some()
            })
    }

    fn stash_taken(&self, folder: &Path, now: &Self) -> bool {
        let Some(stash) = &self.stash else {
            return false;
        };
        now.stash.as_ref() != Some(stash)
            && !reflog(folder, STASH, REFLOG_ENTRIES)
                .iter()
                .any(|entry| entry.starts_with(stash.as_str()))
    }

    fn made_since(&self, folder: &Path) -> HashSet<String> {
        let mut current = self.commit.clone().unwrap_or_else(|| UNBORN.to_owned());
        let mut made = HashSet::from([current.clone()]);
        let entries = reflog(folder, "HEAD", REFLOG_ENTRIES);
        let newer = match &self.reflog {
            Some(marker) => entries.iter().position(|entry| entry == marker),
            None => Some(entries.len()),
        };
        for entry in entries[..newer.unwrap_or(0)].iter().rev() {
            let mut fields = entry.split('\t');
            let (Some(commit), Some(action)) = (fields.next(), fields.nth(1)) else {
                continue;
            };
            if OWN_ACTIONS.iter().any(|own| action.starts_with(own)) && made.contains(&current) {
                made.insert(commit.to_owned());
            }
            current = commit.to_owned();
        }
        made
    }
}

impl Unrecorded {
    pub(super) fn of(base: &Base) -> Result<Self, String> {
        let args = ["ls-files", "-z", "--others", "--directory"];
        let listed = base.git_bytes(&args, None, true)?;
        let paths = records(&listed)
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect::<Vec<_>>();
        Ok(
            if paths.len() > LISTED_PATHS || listed.len() > LISTED_BYTES {
                Self::TooMany
            } else {
                Self::Paths(paths)
            },
        )
    }

    pub(super) fn covers(&self, path: &[u8]) -> bool {
        let path = String::from_utf8_lossy(path).to_lowercase();
        match self {
            Self::TooMany => true,
            Self::Paths(paths) => paths.iter().any(|unrecorded| {
                let unrecorded = unrecorded.to_lowercase();
                path == unrecorded || (unrecorded.ends_with('/') && path.starts_with(&unrecorded))
            }),
        }
    }
}

fn line(folder: &Path, args: &[&str]) -> Option<String> {
    let output = owner_git(folder, args)?;
    Some(String::from_utf8_lossy(&output).trim_end().to_owned())
}

fn reflog(folder: &Path, reference: &str, count: &str) -> Vec<String> {
    let args = [
        "log",
        "-g",
        "-n",
        count,
        "--no-show-signature",
        "--date=raw",
        "--format=%H%x09%gd%x09%gs",
        reference,
        "--",
    ];
    line(folder, &args)
        .map(|entries| entries.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}
