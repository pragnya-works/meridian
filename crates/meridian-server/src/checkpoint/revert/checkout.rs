use crate::checkpoint::elsewhere::owner_git;
use crate::checkpoint::history::{Head, SQUASHED, UNFINISHED};
use crate::checkpoint::staging::Base;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const LOCK_CHECKS: u32 = 100;
const LOCK_PAUSE: Duration = Duration::from_millis(10);

pub(super) enum Watch {
    Plain(PathBuf),
    Watching {
        link: PathBuf,
        linked: Link,
        dir: PathBuf,
        head: Vec<u8>,
        files: Vec<(PathBuf, Option<Stamp>)>,
    },
    Changed,
}

#[derive(PartialEq)]
pub(super) struct Link {
    exists: bool,
    pointer: Option<Vec<u8>>,
}

impl Link {
    fn read(path: &Path) -> Self {
        Self {
            exists: path.symlink_metadata().is_ok(),
            pointer: std::fs::read(path).ok(),
        }
    }
}

#[derive(PartialEq)]
pub(super) struct Stamp {
    modified: SystemTime,
    size: u64,
    #[cfg(unix)]
    inode: u64,
}

fn unlocked(lock: &Path) -> bool {
    for _ in 0..LOCK_CHECKS {
        if matches!(lock.try_exists(), Ok(false)) {
            return true;
        }
        std::thread::sleep(LOCK_PAUSE);
    }
    false
}

fn stamp(path: &Path) -> std::io::Result<Option<Stamp>> {
    let metadata = match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    Ok(Some(Stamp {
        modified: metadata.modified()?,
        size: metadata.len(),
        #[cfg(unix)]
        inode: std::os::unix::fs::MetadataExt::ino(&metadata),
    }))
}

impl Watch {
    pub(super) fn observe(store: &Base, commit: &str, folder: &Path) -> Result<Self, String> {
        let then = match store.record(commit)? {
            Some(record) => record.head,
            None => Head::read(folder),
        };
        let Some(then) = then else {
            return Ok(Self::Plain(folder.join(".git")));
        };
        let link = folder.join(".git");
        let linked = Link::read(&link);
        let args = [
            "rev-parse",
            "--absolute-git-dir",
            "--path-format=absolute",
            "--git-common-dir",
        ];
        let Some(dirs) = owner_git(folder, &args) else {
            return Ok(Self::Changed);
        };
        let dirs = std::str::from_utf8(&dirs).map_err(|e| e.to_string())?;
        let mut lines = dirs.lines();
        let (Some(dir), Some(common), None) = (lines.next(), lines.next(), lines.next()) else {
            return Ok(Self::Changed);
        };
        let dir = PathBuf::from(dir);
        let common = Path::new(common);
        let head = std::fs::read(dir.join("HEAD")).map_err(|e| e.to_string())?;
        let mut paths = vec![
            common.join("packed-refs"),
            common.join("refs/stash"),
            common.join("reftable/tables.list"),
            common.join("logs/refs/stash"),
        ];
        if head.starts_with(b"ref: ") {
            let Some(reference) = owner_git(folder, &["symbolic-ref", "-q", "HEAD"]) else {
                return Ok(Self::Changed);
            };
            let name = std::str::from_utf8(&reference)
                .map_err(|e| e.to_string())?
                .trim_end();
            if !name.starts_with("refs/") || name.split('/').any(|part| part == "..") {
                return Ok(Self::Changed);
            }
            paths.push(common.join(name));
        }
        let mut files = Vec::new();
        for path in paths {
            let saved = stamp(&path).map_err(|e| e.to_string())?;
            files.push((path, saved));
        }
        if !Head::read(folder).is_some_and(|now| now.continues(folder, &then)) {
            return Ok(Self::Changed);
        }
        Ok(Self::Watching {
            link,
            linked,
            dir,
            head,
            files,
        })
    }

    pub(super) fn may_write(&self) -> bool {
        match self {
            Self::Plain(path) => matches!(path.try_exists(), Ok(false)),
            Self::Changed => false,
            Self::Watching {
                link,
                linked,
                dir,
                head,
                files,
            } => {
                Link::read(link) == *linked
                    && unlocked(&dir.join("index.lock"))
                    && UNFINISHED
                        .into_iter()
                        .chain([SQUASHED, "HEAD.lock"])
                        .all(|name| matches!(dir.join(name).try_exists(), Ok(false)))
                    && std::fs::read(dir.join("HEAD")).is_ok_and(|now| now == *head)
                    && files
                        .iter()
                        .all(|(path, saved)| stamp(path).is_ok_and(|now| now == *saved))
            }
        }
    }
}
