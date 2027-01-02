#[cfg(test)]
mod tests;

use super::release::is_retired;
use super::staging::Base;
use super::{CheckpointStore, compaction, locked};
use chrono::{DateTime, Utc};
use meridian_core::ids::{ProjectId, ThreadId};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

const DAY: i64 = 24 * 60 * 60;
const KEEP: Duration = Duration::from_secs(30 * DAY as u64);
const WEEK: Duration = Duration::from_secs(7 * DAY as u64);
const ONE_DAY: Duration = Duration::from_secs(DAY as u64);
const LOOSE_OBJECTS: u64 = 1000;
const UNRECORDED: i64 = 60 * 60;

struct Retained<'a> {
    live: &'a HashMap<ThreadId, Vec<String>>,
    commits: HashSet<&'a str>,
    orphaned_before: i64,
}

struct Commit {
    at: i64,
    parent: Option<String>,
}

impl CheckpointStore {
    pub fn expire(
        &self,
        now: DateTime<Utc>,
        live: &HashMap<ThreadId, Vec<String>>,
    ) -> Result<(), String> {
        let mut failures = BTreeSet::new();
        let expired = cutoff(now, KEEP);
        let retained = Retained {
            live,
            commits: live.values().flatten().map(String::as_str).collect(),
            orphaned_before: expired,
        };
        self.release_all(expired, LOOSE_OBJECTS, &retained, &mut failures)?;
        let recorded = now.timestamp() - UNRECORDED;
        for tighter in [expired, cutoff(now, WEEK), cutoff(now, ONE_DAY), recorded] {
            if self.stopped() || bytes_in(&self.root) <= self.limits.stored_bytes {
                break;
            }
            self.release_all(tighter, 1, &retained, &mut failures)?;
        }
        if self.stopped() {
            return Ok(());
        }
        if bytes_in(&self.root) > self.limits.stored_bytes {
            tracing::warn!("the snapshots that must be kept are over the size limit");
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(Vec::from_iter(failures).join("; "))
        }
    }

    fn release_all(
        &self,
        cutoff: i64,
        loose_limit: u64,
        retained: &Retained<'_>,
        failures: &mut BTreeSet<String>,
    ) -> Result<(), String> {
        for project_id in self.projects()? {
            let lock = self.project_lock(&project_id);
            let repositories = self.repositories(&project_id).unwrap_or_else(|error| {
                failures.insert(format!("{}: {error}", project_id.as_str()));
                Vec::new()
            });
            for repo in repositories {
                let _guard = locked(&lock);
                if !self.stopped()
                    && repo.join("HEAD").exists()
                    && let Err(error) = self.release(&repo, cutoff, loose_limit, retained)
                {
                    failures.insert(format!("{}: {error}", repo.display()));
                }
            }
            let _guard = locked(&lock);
            self.tidy(&project_id);
        }
        Ok(())
    }

    fn release(
        &self,
        repo: &Path,
        cutoff: i64,
        loose_limit: u64,
        retained: &Retained<'_>,
    ) -> Result<(), String> {
        let base = Base::bare(repo);
        retained.forget_spent(&base, cutoff)?;
        let tips = base.git_stdout(&["for-each-ref", "--format=%(objectname)"], false)?;
        if tips.is_empty() {
            return std::fs::remove_dir_all(repo).map_err(|error| error.to_string());
        }
        let history = ["log", "--all", "--no-show-signature", "--format=%H %ct %P"];
        let commits = parse(&base.git_stdout(&history, false)?);
        let listed = repo.join("shallow");
        let before = match std::fs::read_to_string(&listed) {
            Ok(before) => before.lines().map(str::to_owned).collect(),
            Err(error) if error.kind() == ErrorKind::NotFound => BTreeSet::new(),
            Err(error) => return Err(error.to_string()),
        };
        let mut after = boundaries(tips.lines(), &commits, cutoff, &retained.commits);
        after.extend(
            before
                .iter()
                .filter(|id| commits.contains_key(*id))
                .cloned(),
        );
        if after != before {
            compaction::mark(repo);
            write_boundaries(&listed, &after)?;
        }
        if compaction::is_due(repo, loose_limit)? {
            compaction::compact(repo, &|| self.stopped())?;
        }
        Ok(())
    }

    fn projects(&self) -> Result<Vec<ProjectId>, String> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        };
        let mut projects = Vec::new();
        for entry in entries {
            let name = entry.map_err(|error| error.to_string())?.file_name();
            projects.extend(ProjectId::parse(name.to_string_lossy()).ok());
        }
        Ok(projects)
    }
}

fn cutoff(now: DateTime<Utc>, keep: Duration) -> i64 {
    now.timestamp().div_euclid(DAY) * DAY - keep.as_secs() as i64
}

impl Retained<'_> {
    fn forget_spent(&self, base: &Base, cutoff: i64) -> Result<(), String> {
        let refs = ["for-each-ref", "--format=%(refname) %(committerdate:unix)"];
        for line in base.git_stdout(&refs, false)?.lines() {
            let Some((name, at)) = line.split_once(' ') else {
                continue;
            };
            let Ok(at) = at.parse::<i64>() else {
                continue;
            };
            let orphaned = at < self.orphaned_before
                && owner(name).is_some_and(|thread| !self.live.contains_key(&thread));
            if orphaned || (at < cutoff && is_retired(name) && !self.reads_wanted(base, name)?) {
                compaction::mark(&base.repo);
                base.git(&["update-ref", "-d", name], false)?;
            }
        }
        Ok(())
    }

    fn reads_wanted(&self, base: &Base, reference: &str) -> Result<bool, String> {
        let history = ["log", "--no-show-signature", "--format=%H", reference, "--"];
        let listed = base.git_stdout(&history, false)?;
        Ok(listed.lines().any(|id| self.commits.contains(id)))
    }
}

fn owner(reference: &str) -> Option<ThreadId> {
    let id = match reference.strip_prefix("refs/heads/thread-") {
        Some(id) => id,
        None => reference
            .strip_prefix("refs/elsewhere/")?
            .split('/')
            .next()?,
    };
    ThreadId::parse(id).ok()
}

fn bytes_in(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(metadata) if metadata.is_dir() => bytes_in(&entry.path()),
            Ok(metadata) => metadata.len(),
            Err(_) => 0,
        })
        .sum()
}

fn parse(history: &str) -> HashMap<String, Commit> {
    history
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let id = fields.next()?.to_owned();
            let at = fields.next()?.parse().ok()?;
            let parent = fields.next().map(str::to_owned);
            Some((id, Commit { at, parent }))
        })
        .collect()
}

fn lineage<'a>(
    tip: &'a str,
    commits: &'a HashMap<String, Commit>,
) -> impl Iterator<Item = &'a str> {
    std::iter::successors(Some(tip), move |id| commits.get(*id)?.parent.as_deref())
}

fn boundaries<'a>(
    tips: impl Iterator<Item = &'a str>,
    commits: &'a HashMap<String, Commit>,
    cutoff: i64,
    wanted: &HashSet<&str>,
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut needed = HashSet::new();
    for tip in tips {
        let floor = lineage(tip, commits)
            .filter(|id| wanted.contains(*id))
            .last();
        let mut free = floor.is_none_or(|floor| floor == tip);
        let mut at = tip;
        while let Some(parent) = commits.get(at).and_then(|commit| commit.parent.as_deref()) {
            needed.insert(at);
            at = parent;
            let Some(commit) = commits.get(at) else {
                break;
            };
            free |= floor == Some(at);
            if free && commit.at < cutoff {
                if commit.parent.is_some() {
                    found.insert(at.to_owned());
                }
                break;
            }
        }
    }
    found.retain(|id: &String| !needed.contains(id.as_str()));
    found
}

fn write_boundaries(listed: &Path, ids: &BTreeSet<String>) -> Result<(), String> {
    if ids.is_empty() {
        return compaction::missing_is_fine(std::fs::remove_file(listed));
    }
    let next = listed.with_extension("next");
    let text = ids
        .iter()
        .flat_map(|id| [id.as_str(), "\n"])
        .collect::<String>();
    std::fs::write(&next, text)
        .and_then(|()| std::fs::rename(&next, listed))
        .map_err(|error| error.to_string())
}
