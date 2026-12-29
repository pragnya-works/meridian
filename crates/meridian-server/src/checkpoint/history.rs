use super::elsewhere::owner_git;
use super::staging::{Base, UNTRACKED_FOLDERS, records};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const TRAILER: &str = "Meridian-Record: ";
const STASH: &str = "refs/stash";
const FAST_FORWARDED: &str = "cherry-pick: fast-forward";
const UNBORN: &str = "0000000000000000000000000000000000000000";
const REFLOG_ENTRIES: &str = "1000";
const LISTED_PATHS: usize = 16 * 1024;
const LISTED_BYTES: usize = 1024 * 1024;
const FOLDERS_AT_ONCE: usize = 500;
const OWN_ACTIONS: [&str; 6] = [
    "commit: ",
    "commit (amend): ",
    "commit (initial): ",
    "commit (cherry-pick): ",
    "cherry-pick: ",
    "revert: ",
];
pub(super) const SQUASHED: &str = "SQUASH_MSG";
pub(super) const UNFINISHED: [&str; 5] = [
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stash: Option<String>,
    pub commit: Option<String>,
    pub reflog: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stashes: Vec<String>,
    pub unfinished: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Unrecorded {
    Paths(Vec<String>),
    TooMany,
}

pub(super) struct Cover {
    folded: bool,
    names: Option<HashSet<String>>,
}

impl Record {
    pub(super) fn message(&self, subject: &str) -> Result<String, String> {
        let record = serde_json::to_string(self).map_err(|error| error.to_string())?;
        Ok(format!("{subject}\n\n{TRAILER}{record}\n"))
    }

    pub(super) fn parse(commit: &str) -> Result<Option<Self>, String> {
        commit
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix(TRAILER))
            .map(|record| {
                serde_json::from_str(record).map_err(|_| "Invalid snapshot history.".to_owned())
            })
            .transpose()
    }
}

impl Base {
    pub(super) fn record(&self, commit: &str) -> Result<Option<Record>, String> {
        let commit = self.git_bytes(&["cat-file", "commit", commit], None, false)?;
        Record::parse(&String::from_utf8_lossy(&commit))
    }
}

impl Head {
    pub(super) fn read(folder: &Path) -> Option<Self> {
        let checkout = ["rev-parse", "--is-inside-work-tree", "--absolute-git-dir"];
        let checkout = line(folder, &checkout)?;
        let (inside, git_dir) = checkout.split_once('\n')?;
        if inside != "true" || disowned(folder) {
            return None;
        }
        let refs = line(folder, &["show-ref", "--head", STASH]).unwrap_or_default();
        let named = |name: &str| {
            refs.lines()
                .filter_map(|line| line.split_once(' '))
                .find(|(_, reference)| *reference == name)
                .map(|(commit, _)| commit.to_owned())
        };
        let stashes = named(STASH).map_or_else(Vec::new, |_| {
            let entries = reflog(folder, STASH, REFLOG_ENTRIES);
            let ids = entries.iter().filter_map(|entry| entry.split('\t').next());
            ids.map(str::to_owned).collect()
        });
        let git_dir = PathBuf::from(git_dir);
        Some(Self {
            branch: Some(line(folder, &["symbolic-ref", "-q", "HEAD"]).unwrap_or_default()),
            stash: None,
            commit: named("HEAD"),
            reflog: reflog(folder, "HEAD", "1").into_iter().next(),
            stashes,
            unfinished: UNFINISHED
                .iter()
                .chain([&SQUASHED])
                .any(|name| git_dir.join(name).exists())
                || owner_git(folder, &["ls-files", "-u", "-z"])
                    .is_none_or(|files| !files.is_empty()),
        })
    }

    pub(super) fn moved(&self, folder: &Path, now: Option<&Self>) -> bool {
        let Some(now) = now else {
            return true;
        };
        if self.unfinished || now.unfinished || !now.keeps_stashes_of(self) {
            return true;
        }
        if now.commit == self.commit {
            return false;
        }
        let commit = now.commit.as_deref().unwrap_or(UNBORN);
        !self.made_since(folder).contains(commit)
    }

    pub(super) fn continues(&self, folder: &Path, then: &Self) -> bool {
        !self.unfinished
            && !then.unfinished
            && (then.branch.is_none() || self.branch == then.branch)
            && self.keeps_stashes_of(then)
            && then.commit.as_ref().is_none_or(|commit| {
                self.commit.as_ref().is_some_and(|own| {
                    own == commit
                        || (owner_git(folder, &["merge-base", "--is-ancestor", commit, own])
                            .is_some()
                            && then.made_since(folder).contains(own))
                })
            })
    }

    fn keeps_stashes_of(&self, then: &Self) -> bool {
        let kept = self.stashes.iter().collect::<HashSet<_>>();
        then.stashes
            .iter()
            .chain(&then.stash)
            .all(|stash| kept.contains(stash))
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
            let own =
                action != FAST_FORWARDED && OWN_ACTIONS.iter().any(|own| action.starts_with(own));
            if own && made.contains(&current) {
                made.insert(commit.to_owned());
            }
            current = commit.to_owned();
        }
        made
    }
}

impl Unrecorded {
    pub(super) fn of(base: &Base) -> Result<Self, String> {
        let args = [
            "ls-files",
            "-z",
            "--others",
            "--directory",
            "--no-empty-directory",
        ];
        let listed = base.git_bytes(&args, None, true)?;
        if listed.len() > LISTED_BYTES || records(&listed).count() > LISTED_PATHS {
            return Ok(Self::TooMany);
        }
        let mut folders = Vec::new();
        let mut files = Vec::new();
        for path in records(&listed) {
            if path.ends_with(b"/")
                && let Ok(folder) = std::str::from_utf8(path)
            {
                folders.push(folder.to_owned());
            } else {
                files.push(String::from_utf8_lossy(path).into_owned());
            }
        }
        let ignored = ignored(base, &folders);
        let (mut paths, open): (Vec<_>, Vec<_>) = folders.into_iter().partition(|folder| {
            let name = folder.trim_end_matches('/').rsplit('/').next();
            ignored.contains(folder.as_str())
                || name.is_some_and(|name| UNTRACKED_FOLDERS.contains(&name))
                || base.workspace.join(folder).join(".git").exists()
        });
        paths.extend(files);
        let mut bytes = paths.iter().map(String::len).sum::<usize>();
        for folders in open.chunks(FOLDERS_AT_ONCE) {
            let found = inside(base, folders, LISTED_PATHS.saturating_sub(paths.len()))?;
            bytes += found.iter().map(String::len).sum::<usize>();
            if bytes > LISTED_BYTES || paths.len() + found.len() > LISTED_PATHS {
                return Ok(Self::TooMany);
            }
            paths.extend(found);
        }
        Ok(if paths.len() > LISTED_PATHS || bytes > LISTED_BYTES {
            Self::TooMany
        } else {
            Self::Paths(paths)
        })
    }

    pub(super) fn cover(self, sensitive: bool) -> Cover {
        let folded = !sensitive;
        let names = match self {
            Self::TooMany => None,
            Self::Paths(paths) if folded => {
                Some(paths.iter().map(|path| path.to_lowercase()).collect())
            }
            Self::Paths(paths) => Some(paths.into_iter().collect()),
        };
        Cover { folded, names }
    }
}

impl Cover {
    pub(super) fn holds(&self, path: &[u8]) -> bool {
        let Some(names) = &self.names else {
            return true;
        };
        let path = String::from_utf8_lossy(path);
        let path = if self.folded {
            Cow::Owned(path.to_lowercase())
        } else {
            path
        };
        names.contains(path.as_ref())
            || path
                .match_indices('/')
                .any(|(at, _)| names.contains(&path[..=at]))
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

fn disowned(folder: &Path) -> bool {
    !folder.join(".git").exists() && owner_git(folder, &["check-ignore", "-q", "--", "."]).is_some()
}

fn ignored(base: &Base, folders: &[String]) -> HashSet<String> {
    let checkout = base.workspace.join(".git").exists();
    let mut ignored = HashSet::new();
    for folders in folders.chunks(FOLDERS_AT_ONCE) {
        let mut args = vec!["check-ignore", "--"];
        args.extend(folders.iter().map(String::as_str));
        let found = if checkout {
            owner_git(&base.workspace, &args)
        } else {
            base.git_bytes(&args, None, true).ok()
        };
        let found = String::from_utf8_lossy(&found.unwrap_or_default()).into_owned();
        ignored.extend(found.lines().map(str::to_owned));
    }
    ignored
}

fn inside(base: &Base, folders: &[String], room: usize) -> Result<Vec<String>, String> {
    let pathspecs = folders
        .iter()
        .map(|folder| format!(":(literal){folder}"))
        .collect::<Vec<_>>();
    let mut args = vec!["ls-files", "-z", "--others", "--"];
    args.extend(pathspecs.iter().map(String::as_str));
    let listed = base.git_bytes(&args, None, true)?;
    if listed.len() > LISTED_BYTES || records(&listed).count() > room {
        return Ok(folders.to_vec());
    }
    Ok(records(&listed)
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}
