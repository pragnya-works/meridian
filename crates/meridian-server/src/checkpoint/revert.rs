mod changes;
mod checkout;
mod guard;
mod planning;
#[cfg(test)]
mod tests;

use super::elsewhere::real;
use super::files::{Blobs, Entry, Target};
use super::history::{Head, Record};
use super::snapshot::{Nested, commit_snapshot};
use super::staging::{Base, is_stand_in};
use super::{Checkout, CheckpointStore, Stage, join_relative, locked};
use changes::changes;
use meridian_core::domain::Checkpoint;
use meridian_core::ids::{ProjectId, RunId, ThreadId};
use meridian_core::revert::{KeptFile, KeptReason, RepositorySnapshot, RevertPreview};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};

const GONE: &str = "The snapshots of these turns are no longer there. Meridian keeps them for 30 \
                    days, or less when they take up too much space.";

#[derive(Clone, Copy)]
pub struct Workspace<'a> {
    pub project_id: &'a ProjectId,
    pub thread_id: &'a ThreadId,
    pub root: &'a str,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub files: Vec<String>,
    pub kept: Vec<KeptFile>,
}

struct Change {
    path: Vec<u8>,
    before: Option<Entry>,
    after: Option<Entry>,
}

struct Wanted {
    target: Option<Entry>,
    last: Option<Entry>,
    edited: bool,
    since: usize,
    before: String,
}

#[derive(Clone)]
struct TurnSnapshot {
    index: usize,
    before: String,
    after: String,
}

struct Work {
    key: String,
    files: BTreeMap<Vec<u8>, Wanted>,
    turns: Vec<TurnSnapshot>,
}

struct Site {
    base: Base,
    nested: Vec<PathBuf>,
    reference: String,
    root: String,
}

struct PlannedSite {
    head: Option<Head>,
    site: Site,
    path: String,
    key: String,
    now: String,
    reverted: String,
}

struct Plan {
    preview: RevertPreview,
    sites: Vec<PlannedSite>,
}

impl CheckpointStore {
    pub fn preview_revert(
        &self,
        workspace: Workspace<'_>,
        turns: &[Checkpoint],
    ) -> Result<RevertPreview, String> {
        let lock = self.project_lock(workspace.project_id);
        let _guard = locked(&lock);
        self.plan(workspace, turns).map(|plan| plan.preview)
    }

    pub fn revert(
        &self,
        workspace: Workspace<'_>,
        turns: &[Checkpoint],
        plan: &str,
        record: impl FnOnce(&[RepositorySnapshot], &[KeptFile]) -> Result<(), String>,
    ) -> Result<Applied, String> {
        let lock = self.project_lock(workspace.project_id);
        let _guard = locked(&lock);
        let current = self.plan(workspace, turns)?;
        if current.preview.plan != plan {
            return Err(
                "The files changed after you reviewed the revert. Review it again.".to_owned(),
            );
        }
        let Some(start) = turns.first().filter(|_| !current.sites.is_empty()) else {
            return Err(if current.preview.kept.is_empty() {
                "The files are already as they were before this turn.".to_owned()
            } else {
                "None of these files can be put back safely.".to_owned()
            });
        };
        let repositories = current
            .sites
            .into_iter()
            .map(|site| commit_both(workspace, &start.run_id, site))
            .collect::<Result<Vec<_>, _>>()?;
        record(&repositories, &current.preview.kept)?;
        self.swap(workspace, repositories)
    }

    pub fn resume_revert(
        &self,
        workspace: Workspace<'_>,
        start: &Checkpoint,
        repositories: &[RepositorySnapshot],
    ) -> Result<Applied, String> {
        refuse_moved(workspace, [start])?;
        let lock = self.project_lock(workspace.project_id);
        let _guard = locked(&lock);
        self.swap(workspace, repositories.to_vec())
    }

    pub fn undo_revert(
        &self,
        workspace: Workspace<'_>,
        start: &Checkpoint,
        repositories: &[RepositorySnapshot],
    ) -> Result<Applied, String> {
        refuse_moved(workspace, [start])?;
        let lock = self.project_lock(workspace.project_id);
        let _guard = locked(&lock);
        self.refuse_busy(workspace, repositories.iter().map(|known| &known.path))?;
        let swapped = repositories
            .iter()
            .cloned()
            .map(|known| RepositorySnapshot {
                before: known.after,
                after: known.before,
                ..known
            });
        self.swap(workspace, swapped.collect())
    }

    fn swap(
        &self,
        workspace: Workspace<'_>,
        repositories: Vec<RepositorySnapshot>,
    ) -> Result<Applied, String> {
        let mut work = Vec::new();
        for repository in repositories {
            let store = Base::bare(&self.repository(workspace.project_id, &repository.key));
            let changes = changes(&store, &repository.before, &repository.after)
                .map_err(|_| GONE.to_owned())?;
            work.push((repository, store, changes));
        }
        let mut applied = Applied::default();
        for (repository, store, changes) in work {
            let opened = folder_of(workspace.root, &repository.path).and_then(|root| {
                Blobs::open(store.command(&["cat-file", "--batch"], false)).and_then(|blobs| {
                    checkout::Watch::observe(&store, &repository.before, &root)
                        .map(|watch| (root, blobs, watch))
                })
            });
            let (root, mut blobs, watch) = match opened {
                Ok(opened) => opened,
                Err(message) => {
                    applied.kept.extend(changes.iter().map(|change| {
                        let message = message.clone();
                        kept(
                            &repository.path,
                            &change.path,
                            KeptReason::Failed { message },
                        )
                    }));
                    continue;
                }
            };
            let (gone, written): (Vec<_>, Vec<_>) =
                changes.iter().partition(|change| change.after.is_none());
            for change in gone.into_iter().chain(written) {
                let result = match Target::new(&root, &change.path) {
                    Some(target) => target.replace(
                        change.before.as_ref(),
                        change.after.as_ref(),
                        &mut blobs,
                        || watch.may_write(),
                    ),
                    None => Err(KeptReason::NotRecorded),
                };
                match result {
                    Ok(()) => applied.files.push(shown(&repository.path, &change.path)),
                    Err(reason) => {
                        applied
                            .kept
                            .push(kept(&repository.path, &change.path, reason));
                    }
                }
            }
        }
        applied.files.sort();
        applied
            .kept
            .sort_by(|left, right| left.path.cmp(&right.path));
        Ok(applied)
    }

    fn refuse_busy<'a>(
        &self,
        workspace: Workspace<'_>,
        paths: impl Iterator<Item = &'a String>,
    ) -> Result<(), String> {
        let root = real(Path::new(workspace.root));
        let folders = paths
            .filter(|path| Path::new(path).is_absolute())
            .map(PathBuf::from)
            .chain([root])
            .collect::<Vec<_>>();
        let busy = locked(&self.starts)
            .iter()
            .filter(|(thread, _)| *thread != workspace.thread_id)
            .any(|(_, (_, start))| {
                folders
                    .iter()
                    .any(|folder| folder.starts_with(&start.root) || start.root.starts_with(folder))
            });
        if busy {
            return Err(
                "Another thread’s agent is working in this folder. Try again when it is done."
                    .to_owned(),
            );
        }
        Ok(())
    }
}

fn refuse_moved<'a>(
    workspace: Workspace<'_>,
    turns: impl IntoIterator<Item = &'a Checkpoint>,
) -> Result<(), String> {
    let mut folders = turns
        .into_iter()
        .filter_map(|turn| turn.workspace.as_deref());
    if folders.any(|folder| folder != workspace.root) {
        return Err(
            "This thread works in another folder now, so files its earlier turns changed can’t \
             be put back."
                .to_owned(),
        );
    }
    Ok(())
}

fn commit_both(
    workspace: Workspace<'_>,
    run_id: &RunId,
    planned: PlannedSite,
) -> Result<RepositorySnapshot, String> {
    let checkout = Checkout {
        project_id: workspace.project_id,
        run_id,
        reference: planned.site.reference,
        root: &planned.site.root,
        since: None,
        stage: Stage::Before,
    };
    if Head::read(&planned.site.base.workspace) != planned.head {
        return Err("The checkout changed. Review it again.".into());
    }
    let record = Record {
        run: run_id.as_str().to_owned(),
        head: planned.head,
        ..Record::default()
    };
    let commit = |tree: &str| {
        commit_snapshot(
            &planned.site.base,
            &checkout,
            tree,
            &Nested::default(),
            &record,
        )
        .map(|snapshot| snapshot.commit)
    };
    Ok(RepositorySnapshot {
        before: commit(&planned.now)?,
        after: commit(&planned.reverted)?,
        path: planned.path,
        key: planned.key,
    })
}

fn folder_of(root: &str, path: &str) -> Result<PathBuf, String> {
    let root = Path::new(root);
    let folder = root.join(path);
    let gone = || "Its repository is no longer there".to_owned();
    if path.is_empty() {
        return folder.is_dir().then(|| root.to_owned()).ok_or_else(gone);
    }
    let direct = Path::new(path).is_absolute()
        || Path::new(path)
            .components()
            .scan(root.to_owned(), |at, part| {
                at.push(part);
                Some(
                    matches!(part, Component::Normal(_))
                        && std::fs::symlink_metadata(at).is_ok_and(|metadata| metadata.is_dir()),
                )
            })
            .all(|folder| folder);
    if direct && folder.join(".git").exists() {
        Ok(folder)
    } else {
        Err(gone())
    }
}

fn shown(repository: &str, path: &[u8]) -> String {
    join_relative(repository, &String::from_utf8_lossy(path))
}

fn kept(repository: &str, path: &[u8], reason: KeptReason) -> KeptFile {
    KeptFile {
        path: shown(repository, path),
        reason,
    }
}

impl Base {
    fn tree_with(
        &self,
        tree: &str,
        edits: &[(&Vec<u8>, Option<&Entry>)],
    ) -> Result<String, String> {
        let scratch = Self {
            repo: self.repo.clone(),
            workspace: self.workspace.clone(),
            index: self.index.with_extension("revert"),
            objects: None,
        };
        let mut lines = Vec::new();
        for (path, entry) in edits {
            let (mode, id) = match entry {
                Some(entry) => (entry.mode.as_str(), entry.id.as_str()),
                None => ("0", "0000000000000000000000000000000000000000"),
            };
            lines.extend_from_slice(format!("{mode} {id}\t").as_bytes());
            lines.extend_from_slice(path);
            lines.push(0);
        }
        scratch.discard_index();
        let result = scratch.git(&["read-tree", tree], true).and_then(|()| {
            scratch.git_bytes(&["update-index", "-z", "--index-info"], Some(&lines), true)?;
            scratch.git_stdout(&["write-tree"], true)
        });
        scratch.discard_index();
        result
    }

    fn stand_ins<'a>(
        &self,
        entries: impl Iterator<Item = &'a Entry>,
    ) -> Result<HashSet<String>, String> {
        let ids = entries
            .map(|entry| entry.id.as_str())
            .collect::<BTreeSet<_>>();
        let mut found = HashSet::new();
        if ids.is_empty() {
            return Ok(found);
        }
        let mut blobs = Blobs::open(self.command(&["cat-file", "--batch"], false))?;
        for id in ids {
            if blobs.read(id).is_ok_and(|content| is_stand_in(&content)) {
                found.insert(id.to_owned());
            }
        }
        Ok(found)
    }
}
