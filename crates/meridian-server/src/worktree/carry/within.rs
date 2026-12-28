use std::ffi::OsStr;
use std::path::Path;

pub(super) const SHARED: [&str; 16] = [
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
const OWN: [&str; 2] = ["config.worktree", "index"];

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Within {
    Files,
    Database,
    PartOfDatabase,
    Objects,
}

pub(super) enum Link {
    Kept,
    Followed,
    LeftOut,
}

impl Within {
    pub(super) fn entering(self, folder: &Path) -> Self {
        let named = |name: &str| folder.file_name().is_some_and(|found| found == name);
        let has_head = || folder.join("HEAD").is_file();
        match self {
            Self::Files if named(".git") && has_head() => Self::Database,
            Self::Files => Self::Files,
            Self::Database if named("hooks") => Self::Files,
            Self::Database | Self::PartOfDatabase if named("objects") => Self::Objects,
            Self::PartOfDatabase if has_head() && folder.join("objects").is_dir() => Self::Database,
            Self::Database | Self::PartOfDatabase => Self::PartOfDatabase,
            Self::Objects => Self::Objects,
        }
    }

    pub(super) fn leaves_out(self, name: &OsStr) -> bool {
        let held_by_git = name == "gc.pid" || name.as_encoded_bytes().ends_with(b".lock");
        self != Self::Files && held_by_git
    }

    pub(super) fn link(self, name: &OsStr) -> Link {
        let is_stored_in = || SHARED.iter().chain(&OWN).any(|part| name == *part);
        match self {
            Self::Files => Link::Kept,
            _ if name == "HEAD" => Link::Kept,
            Self::Database if !is_stored_in() => Link::LeftOut,
            _ => Link::Followed,
        }
    }
}
