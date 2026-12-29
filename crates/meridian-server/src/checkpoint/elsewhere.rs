#[cfg(test)]
mod tests;

use super::evidence::Evidence;
use super::staging::{Base, Limits, is_file_at, stand_in_text};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

const MAX_RECORDED: usize = 16;

pub(super) struct Inside {
    pub key: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Repository {
    pub path: PathBuf,
    pub key: String,
}

pub(super) struct Start {
    pub at: SystemTime,
    pub root: PathBuf,
    pub error: Option<String>,
    pub recorded: HashMap<PathBuf, (String, Option<String>)>,
    pub skipped: HashSet<PathBuf>,
    pub shared: bool,
}

pub(super) struct Surroundings<'a> {
    root: PathBuf,
    managed: Option<PathBuf>,
    evidence: &'a Evidence,
    worktrees: Vec<Worktree>,
}

struct Worktree {
    repository: Repository,
    main: bool,
}

impl<'a> Surroundings<'a> {
    pub(super) fn new(
        root: &Path,
        managed: Option<&Path>,
        evidence: &'a Evidence,
        inside: &[Inside],
    ) -> Self {
        let mut surroundings = Self {
            root: real(root),
            managed: managed.map(real),
            evidence,
            worktrees: Vec::new(),
        };
        for owner in inside {
            for (index, path) in worktrees(&owner.path).into_iter().enumerate() {
                let path = real(&path);
                let known = surroundings
                    .worktrees
                    .iter()
                    .any(|worktree| worktree.repository.path == path);
                if !known && surroundings.is_elsewhere(&path) {
                    surroundings.worktrees.push(Worktree {
                        repository: Repository {
                            path,
                            key: owner.key.clone(),
                        },
                        main: index == 0,
                    });
                }
            }
        }
        surroundings
    }

    fn is_elsewhere(&self, path: &Path) -> bool {
        let home = std::env::home_dir().map(|home| real(&home));
        path.join(".git").exists()
            && !path.starts_with(&self.root)
            && !self.root.starts_with(path)
            && !home.is_some_and(|home| home.starts_with(path))
    }

    pub(super) fn worked_in(&self) -> Vec<Repository> {
        let mut found = self
            .worktrees
            .iter()
            .filter(|worktree| {
                let path = &worktree.repository.path;
                self.evidence.worked_in(path)
                    || (!worktree.main && self.evidence.names(path, &self.root))
            })
            .map(|worktree| worktree.repository.clone())
            .collect::<Vec<_>>();
        for folder in self.evidence.folders() {
            if let Some(path) = checkout_of(folder)
                && self.is_elsewhere(&path)
                && !found.iter().any(|repository| repository.path == path)
            {
                let known = self
                    .worktrees
                    .iter()
                    .find(|worktree| worktree.repository.path == path);
                found.push(match known {
                    Some(worktree) => worktree.repository.clone(),
                    None => Repository {
                        key: path.to_string_lossy().into_owned(),
                        path,
                    },
                });
            }
        }
        found.sort_by(|left, right| left.path.cmp(&right.path));
        let mut outermost: Vec<Repository> = Vec::new();
        for repository in found {
            if !outermost
                .iter()
                .any(|outer| repository.path.starts_with(&outer.path))
            {
                outermost.push(repository);
            }
        }
        outermost
    }

    pub(super) fn to_record(&self) -> (Vec<Repository>, HashSet<PathBuf>) {
        let mut record = self.worked_in();
        let mut others = self
            .worktrees
            .iter()
            .map(|worktree| &worktree.repository)
            .filter(|repository| {
                !self
                    .managed
                    .as_ref()
                    .is_some_and(|managed| repository.path.starts_with(managed))
                    && !record
                        .iter()
                        .any(|known| repository.path.starts_with(&known.path))
            })
            .cloned()
            .collect::<Vec<_>>();
        others.sort_by_cached_key(|repository| std::cmp::Reverse(last_used(&repository.path)));
        record.extend(others);
        let skipped = record.split_off(record.len().min(MAX_RECORDED));
        (
            record,
            skipped
                .into_iter()
                .map(|repository| repository.path)
                .collect(),
        )
    }
}

pub(super) fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

fn checkout_of(folder: &Path) -> Option<PathBuf> {
    let existing = folder.ancestors().find(|folder| folder.is_dir())?;
    real(existing)
        .ancestors()
        .find(|folder| folder.join(".git").exists())
        .map(Path::to_owned)
}

fn worktrees(owner: &Path) -> Vec<PathBuf> {
    let git = owner.join(".git");
    if git.is_dir() && !git.join("worktrees").is_dir() {
        return Vec::new();
    }
    let (listed, end) = match owner_git(owner, &["worktree", "list", "--porcelain", "-z"]) {
        Some(listed) => (listed, 0),
        None => (
            owner_git(owner, &["worktree", "list", "--porcelain"]).unwrap_or_default(),
            b'\n',
        ),
    };
    listed
        .split(|byte| *byte == end)
        .filter_map(|line| line.strip_prefix(b"worktree "))
        .map(|path| super::staging::path_from_bytes(path).into_owned())
        .collect()
}

fn last_used(checkout: &Path) -> Option<SystemTime> {
    let git = checkout.join(".git");
    let folder = match std::fs::read_to_string(&git) {
        Ok(link) => checkout.join(link.strip_prefix("gitdir: ")?.trim()),
        Err(_) => git,
    };
    std::fs::metadata(folder.join("index"))
        .ok()?
        .modified()
        .ok()
}

pub(super) fn owner_git(checkout: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = Command::new("git");
    command
        .current_dir(checkout)
        .args(["-c", "core.fsmonitor=false"])
        .args(["-c", "filter.lfs.clean=", "-c", "filter.lfs.process="])
        .args(["-c", "filter.lfs.required=false"])
        .args(args);
    for key in crate::git::SCRUBBED_ENV {
        command.env_remove(key);
    }
    command.env("GIT_OPTIONAL_LOCKS", "0");
    let output = command.output().ok()?;
    output.status.success().then_some(output.stdout)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Origin {
    Empty,
    Commit(String),
}

pub(super) fn origin(checkout: &Path, since: SystemTime) -> Option<Origin> {
    let created = std::fs::symlink_metadata(checkout.join(".git")).ok()?;
    if created.created().ok()? < since {
        return None;
    }
    let path = owner_git(checkout, &["rev-parse", "--git-path", "logs/HEAD"])?;
    let path = String::from_utf8(path).ok()?;
    let Ok(log) = std::fs::read(checkout.join(path.trim_end_matches('\n'))) else {
        let unborn = owner_git(checkout, &["rev-parse", "--verify", "-q", "HEAD"]).is_none();
        return unborn.then_some(Origin::Empty);
    };
    let first = String::from_utf8_lossy(log.split(|byte| *byte == b'\n').next()?).into_owned();
    let (head, message) = first.split_once('\t').unwrap_or((&first, ""));
    if message.starts_with("commit (initial)") {
        return Some(Origin::Empty);
    }
    let mut ids = head.split(' ');
    let (before, commit) = (ids.next()?, ids.next()?);
    let seconds = head.rsplit(' ').nth(1)?.parse::<u64>().ok()?;
    let at = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))?
        .checked_add(Duration::from_secs(1))?;
    (before.bytes().all(|byte| byte == b'0') && at >= since)
        .then(|| Origin::Commit(commit.to_owned()))
}

impl Base {
    fn within_limits(
        &self,
        mut files: Vec<(String, String, Vec<u8>)>,
        limits: Limits,
    ) -> Result<Vec<(String, String, Vec<u8>)>, String> {
        let ids = files
            .iter()
            .flat_map(|(_, id, _)| [id.as_bytes(), b"\n"].concat())
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(files);
        }
        let sizes = self.git_bytes(&["cat-file", "--batch-check"], Some(&ids), false)?;
        for ((_, id, _), line) in files.iter_mut().zip(sizes.split(|byte| *byte == b'\n')) {
            let size = String::from_utf8_lossy(line)
                .rsplit(' ')
                .next()
                .and_then(|size| size.parse::<u64>().ok())
                .ok_or_else(|| format!("cannot size a file in {}", self.workspace.display()))?;
            if size > limits.file_bytes {
                let text = stand_in_text(&format!("Over {} bytes", limits.file_bytes), size, None);
                let blob = self.git_bytes(
                    &["hash-object", "-w", "--stdin"],
                    Some(text.as_bytes()),
                    false,
                )?;
                *id = String::from_utf8_lossy(&blob).trim().to_owned();
            }
        }
        Ok(files)
    }

    pub(super) fn before_turn(
        &self,
        tree: &str,
        commit: &str,
        limits: Limits,
    ) -> Result<(String, Self), String> {
        let unreadable = || format!("cannot read where {} began", self.workspace.display());
        let read = |args: &[&str]| owner_git(&self.workspace, args).ok_or_else(unreadable);
        let objects = read(&["rev-parse", "--git-path", "objects"])?;
        let objects = super::staging::path_from_bytes(objects.trim_ascii_end()).into_owned();
        let base = Self {
            repo: self.repo.clone(),
            workspace: self.workspace.clone(),
            index: self.index.with_extension("before"),
            objects: Some(self.workspace.join(objects)),
        };
        let listed = read(&["ls-tree", "-r", "-z", "--name-only", "--full-tree", commit])?;
        let original = super::staging::records(&listed).collect::<HashSet<_>>();
        let changed = read(&[
            "diff",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules",
            commit,
            "--",
        ])?;
        base.discard_index();
        base.git(&["read-tree", tree], true)?;
        let current = base.git_bytes(&["ls-files", "-z", "--cached"], None, true)?;
        let current = super::staging::records(&current).collect::<BTreeSet<_>>();
        let mut added = Vec::new();
        for path in current.iter().filter(|path| !original.contains(*path)) {
            added.extend_from_slice(path);
            added.push(0);
        }
        base.remove_entries(&added)?;
        let mut originals = Vec::new();
        let mut records = super::staging::records(&changed);
        while let (Some(change), Some(path)) = (records.next(), records.next()) {
            let change = String::from_utf8_lossy(change);
            let mut fields = change.trim_start_matches(':').split(' ');
            let (Some(mode), Some(id)) = (fields.next(), fields.nth(1)) else {
                return Err(unreadable());
            };
            let gone = !is_file_at(&self.workspace, path);
            if mode != "160000" && original.contains(path) && (gone || current.contains(path)) {
                originals.push((mode.to_owned(), id.to_owned(), path.to_vec()));
            }
        }
        let mut put_back = Vec::new();
        for (mode, id, path) in base.within_limits(originals, limits)? {
            put_back.extend_from_slice(format!("{mode} {id}\t").as_bytes());
            put_back.extend_from_slice(&path);
            put_back.push(0);
        }
        base.git_bytes(
            &["update-index", "-z", "--index-info"],
            Some(&put_back),
            true,
        )?;
        let before = base.git_stdout(&["write-tree"], true);
        base.discard_index();
        Ok((before?, base))
    }
}
