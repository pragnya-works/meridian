use super::files::{as_private_as, create, entry_over, failure, names};
use super::nested::{is_repository, path_of};
use super::within::{SHARED, Within};
use crate::worktree::git;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub(super) struct Database {
    own: PathBuf,
    shared: Option<PathBuf>,
}

impl Database {
    const LINKS: [&str; 4] = ["commondir", "gitdir", "locked", "worktrees"];

    pub(super) fn of(repository: &Path) -> Option<Self> {
        let link = repository.join(".git");
        if link.is_dir() {
            return Some(Self {
                own: link,
                shared: None,
            });
        }
        if !link.is_file() || !is_repository(repository) {
            return None;
        }
        let find = |which: &str| {
            let args = ["rev-parse", "--path-format=absolute", which];
            let found = git(repository, &args).ok()?;
            std::fs::canonicalize(found.strip_suffix('\n').unwrap_or(&found)).ok()
        };
        let own = find("--git-dir")?;
        let shared = find("--git-common-dir")?;
        let shared = (shared != own).then_some(shared);
        Some(Self { own, shared })
    }

    pub(super) fn copy(&self, to: &Path) -> Result<(), String> {
        create(to)?;
        if let Some(shared) = &self.shared {
            for name in SHARED {
                let part = shared.join(name);
                let exists = part.try_exists().map_err(|error| failure(&part, &error))?;
                if exists {
                    entry_over(&part, &to.join(name), Within::Database)?;
                }
            }
        }
        for name in names(&self.own)? {
            if !Self::LINKS.iter().any(|link| name == *link) {
                entry_over(&self.own.join(&name), &to.join(&name), Within::Database)?;
            }
        }
        for config in ["config", "config.worktree"] {
            let config = to.join(config);
            let Some(config) = config.to_str().filter(|_| config.is_file()) else {
                continue;
            };
            let bound = ["config", "--file", config, "core.worktree"];
            if git(&self.own, &bound).is_ok() {
                let unbind = ["config", "--file", config, "--unset-all", "core.worktree"];
                git(&self.own, &unbind)?;
            }
        }
        let objects_of = self.shared.as_ref().unwrap_or(&self.own);
        own_borrowed_objects(objects_of, to)?;
        as_private_as(objects_of, to)
    }
}

fn own_borrowed_objects(from: &Path, to: &Path) -> Result<(), String> {
    let list = |database: &Path| database.join("objects/info/alternates");
    let (borrowed, kept) = (list(from), list(to));
    let borrowed = match std::fs::read(&borrowed) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        borrowed => borrowed.map_err(|error| failure(&list(from), &error))?,
    };
    let objects = from.join("objects");
    let mut absolute = Vec::new();
    for line in borrowed.split(|byte| *byte == b'\n') {
        let is_path = !matches!(line.first(), None | Some(b'"' | b'#'));
        let path = is_path.then(|| objects.join(path_of(line)));
        let line = path
            .as_ref()
            .map_or(line, |path| path.as_os_str().as_encoded_bytes());
        absolute.extend_from_slice(line);
        absolute.push(b'\n');
    }
    std::fs::write(&kept, absolute).map_err(|error| failure(&kept, &error))?;
    let repack = ["--git-dir=.", "repack", "-a", "-d", "-q"];
    match git(to, &repack) {
        Ok(_) => std::fs::remove_file(&kept).map_err(|error| failure(&kept, &error)),
        Err(error) if is_whole(from) => Err(error),
        Err(_) => Ok(()),
    }
}

fn is_whole(database: &Path) -> bool {
    let everything = ["--git-dir=.", "rev-list", "--objects", "--all", "--quiet"];
    git(database, &everything).is_ok()
}
