use crate::diff::split_git_diff;
use crate::file_inspector::changes::{Changes, Revision};
use chrono::Utc;
use meridian_server::git::{DiffFile, DiffScope, GitDiff};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Source {
    #[default]
    Turns,
    Uncommitted,
    Branch,
}

impl Source {
    pub(crate) fn scope(self) -> Option<DiffScope> {
        match self {
            Self::Turns => None,
            Self::Uncommitted => Some(DiffScope::Uncommitted),
            Self::Branch => Some(DiffScope::Branch),
        }
    }

    pub(crate) fn revision(scope: DiffScope) -> &'static str {
        match scope {
            DiffScope::Uncommitted => "git:uncommitted",
            DiffScope::Branch => "git:branch",
        }
    }
}

pub(crate) struct Loaded<T> {
    pub value: Option<T>,
    pub error: Option<String>,
    pub(super) in_flight: bool,
    pub(super) stale: bool,
}

impl<T> Default for Loaded<T> {
    fn default() -> Self {
        Self {
            value: None,
            error: None,
            in_flight: false,
            stale: true,
        }
    }
}

impl<T> Loaded<T> {
    pub(crate) fn loading(&self) -> bool {
        self.in_flight || (self.stale && self.value.is_none() && self.error.is_none())
    }

    pub(super) fn settle(&mut self, result: Result<T, String>) {
        self.in_flight = false;
        match result {
            Ok(value) => {
                self.value = Some(value);
                self.error = None;
            }
            Err(error) => {
                self.value = None;
                self.error = Some(error);
            }
        }
    }

    pub(super) fn take_due(&mut self) -> bool {
        if self.stale && !self.in_flight {
            self.stale = false;
            self.in_flight = true;
            true
        } else {
            false
        }
    }
}

pub(crate) struct Diff {
    pub files: Vec<DiffFile>,
    pub against: Option<String>,
    pub truncated: bool,
    pub commits: Option<u32>,
    pub revisions: Changes,
    pub(super) patch: String,
}

impl Diff {
    pub(super) fn new(diff: GitDiff) -> Self {
        let source = Source::revision(diff.scope);
        let (label, detail) = match diff.scope {
            DiffScope::Uncommitted => ("Uncommitted", "vs HEAD".to_owned()),
            DiffScope::Branch => (
                "Branch",
                format!("vs {}", diff.against.as_deref().unwrap_or("base")),
            ),
        };
        let now = Utc::now();
        let mut revisions = Changes::new();
        for (path, lines) in split_git_diff(&diff.patch) {
            let mut revision = Revision::new(source.to_owned(), label, now);
            revision.detail = Some(detail.clone());
            revision.extend(lines);
            revisions.insert(path, vec![revision]);
        }
        Self {
            files: diff.files,
            against: diff.against,
            truncated: diff.truncated,
            commits: diff.commits,
            revisions,
            patch: diff.patch,
        }
    }

    pub(super) fn shows(&self, diff: &GitDiff) -> bool {
        self.truncated == diff.truncated
            && self.commits == diff.commits
            && self.against == diff.against
            && self.files == diff.files
            && self.patch == diff.patch
    }

    pub(crate) fn revision(&self, path: &str) -> Option<&Revision> {
        self.revisions
            .get(path)
            .and_then(|revisions| revisions.first())
    }
}
