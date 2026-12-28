use super::files::{Within, as_private_as, create, entry_over, failure, names};
use super::nested::is_repository;
use crate::worktree::git;
use std::path::{Path, PathBuf};

pub(super) struct Database {
    own: PathBuf,
    shared: Option<PathBuf>,
}

impl Database {
    const SHARED: [&str; 16] = [
        "branches",
        "common",
        "config",
        "hooks",
        "info",
        "lfs",
        "logs",
        "modules",
        "objects",
        "packed-refs",
        "refs",
        "reftable",
        "remotes",
        "rr-cache",
        "shallow",
        "svn",
    ];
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
            for name in Self::SHARED {
                if !shared.join(name).exists() {
                    continue;
                }
                entry_over(&shared.join(name), &to.join(name), Within::Database)?;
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
    let Ok(borrowed) = std::fs::read_to_string(list(from)) else {
        return Ok(());
    };
    let objects = from.join("objects");
    let absolute = borrowed
        .lines()
        .map(|line| match line.starts_with(['"', '#']) {
            true => format!("{line}\n"),
            false => format!("{}\n", objects.join(line).display()),
        });
    let kept = list(to);
    std::fs::write(&kept, absolute.collect::<String>()).map_err(|error| failure(&kept, &error))?;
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
