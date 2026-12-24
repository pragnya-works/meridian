use super::elsewhere::real;
use super::files::{Blobs, Entry, Target};
use super::snapshot::{Nested, commit_snapshot, find_nested_repositories, open_shadow};
use super::staging::{Base, is_stand_in, path_from_bytes, records};
use super::{
    Checkout, CheckpointStore, elsewhere_reference, index_path, join_relative, locked,
    own_reference,
};
use meridian_core::domain::Checkpoint;
use meridian_core::ids::{ProjectId, RunId, ThreadId};
use meridian_core::revert::{
    FileChange, KeptFile, KeptReason, PlannedFile, RepositorySnapshot, RevertPreview, RevertStatus,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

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
}

struct Work {
    key: String,
    files: BTreeMap<Vec<u8>, Wanted>,
}

struct Site {
    base: Base,
    nested: Vec<PathBuf>,
    reference: String,
    root: String,
}

struct PlannedSite {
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
            return Err("The files are already as they were before this turn.".to_owned());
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
            let changes = changes(&store, &repository.before, &repository.after)?;
            work.push((repository, store, changes));
        }
        let mut applied = Applied::default();
        for (repository, store, changes) in work {
            let opened = folder_of(workspace.root, &repository.path).and_then(|root| {
                Blobs::open(store.command(&["cat-file", "--batch"], false))
                    .map(|blobs| (root, blobs))
            });
            let (root, mut blobs) = match opened {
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
                    Some(target) => {
                        target.replace(change.before.as_ref(), change.after.as_ref(), &mut blobs)
                    }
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

    fn plan(&self, workspace: Workspace<'_>, turns: &[Checkpoint]) -> Result<Plan, String> {
        refuse_moved(workspace, turns)?;
        let mut plan = Plan {
            preview: RevertPreview {
                plan: String::new(),
                turns: turns.len(),
                files: vec![],
                kept: vec![],
                unrecorded_turns: turns.iter().filter(|turn| turn.error.is_some()).count(),
            },
            sites: vec![],
        };
        let (work, unknown) = self.work(workspace, turns)?;
        self.refuse_busy(workspace, work.keys())?;
        plan.preview
            .kept
            .extend(unknown.into_iter().map(|path| KeptFile {
                path,
                reason: KeptReason::NotRecorded,
            }));
        let mut identity = Vec::new();
        for (path, work) in work {
            let changes = match self.site(workspace, &path, &work.key) {
                Ok(site) => self.plan_site(site, &path, work, &mut plan)?,
                Err(message) => {
                    plan.preview.kept.extend(work.files.keys().map(|file| {
                        let message = message.clone();
                        kept(&path, file, KeptReason::Failed { message })
                    }));
                    continue;
                }
            };
            identity.extend_from_slice(path.as_bytes());
            identity.push(0);
            identity.extend(changes);
        }
        plan.preview
            .files
            .sort_by(|left, right| left.path.cmp(&right.path));
        plan.preview
            .kept
            .sort_by(|left, right| left.path.cmp(&right.path));
        for file in &plan.preview.kept {
            identity.extend_from_slice(file.path.as_bytes());
            identity.push(0);
        }
        let store = Base::bare(&self.repository(workspace.project_id, ""));
        open_shadow(&store.repo)?;
        let id = store.git_bytes(&["hash-object", "--stdin"], Some(&identity), false)?;
        plan.preview.plan = String::from_utf8_lossy(&id).trim().to_owned();
        Ok(plan)
    }

    fn work(
        &self,
        workspace: Workspace<'_>,
        turns: &[Checkpoint],
    ) -> Result<(BTreeMap<String, Work>, BTreeSet<String>), String> {
        let mut steps = Vec::new();
        for turn in turns {
            steps.push((turn.created_at, Some(turn), turn.snapshots()));
            if let Some(revert) = &turn.revert
                && revert.status == RevertStatus::Reverted
            {
                steps.push((revert.requested_at, None, revert.repositories.clone()));
            }
        }
        steps.sort_by_key(|(at, _, _)| *at);

        let mut work = BTreeMap::<String, Work>::new();
        let mut unknown = BTreeSet::new();
        for (_, turn, snapshots) in steps {
            let mut listed = turn
                .map(|turn| turn.files.iter().map(|file| &file.path).collect())
                .unwrap_or_else(HashSet::new);
            for snapshot in snapshots {
                let store = Base::bare(&self.repository(workspace.project_id, &snapshot.key));
                let changes = changes(&store, &snapshot.before, &snapshot.after)
                    .map_err(|_| "The snapshots of these turns are no longer there.".to_owned())?;
                for change in changes {
                    if turn.is_none() {
                        if let Some(wanted) = work
                            .get_mut(&snapshot.path)
                            .and_then(|work| work.files.get_mut(&change.path))
                        {
                            wanted.last = change.after;
                        }
                        continue;
                    }
                    let shown = shown(&snapshot.path, &change.path);
                    if !listed.remove(&shown) {
                        continue;
                    }
                    let work = work.entry(snapshot.path.clone()).or_insert_with(|| Work {
                        key: snapshot.key.clone(),
                        files: BTreeMap::new(),
                    });
                    work.files
                        .entry(change.path)
                        .and_modify(|wanted| {
                            wanted.edited |= wanted.last != change.before;
                            wanted.last.clone_from(&change.after);
                        })
                        .or_insert(Wanted {
                            target: change.before,
                            last: change.after,
                            edited: false,
                        });
                }
            }
            unknown.extend(listed.into_iter().cloned());
        }
        for (path, work) in &work {
            for file in work.files.keys() {
                unknown.remove(&shown(path, file));
            }
        }
        Ok((work, unknown))
    }

    fn plan_site(
        &self,
        site: Site,
        path: &str,
        work: Work,
        plan: &mut Plan,
    ) -> Result<Vec<u8>, String> {
        let base = &site.base;
        let untracked_folders = !base.workspace.join(".git").exists();
        let now = self.write_tree(base, &site.nested, untracked_folders)?;
        let entries = entries(base, &now, &work.files)?;
        let unrecorded = base.stand_ins(
            work.files
                .iter()
                .flat_map(|(file, wanted)| [wanted.target.as_ref(), entries.get(file)])
                .flatten(),
        )?;
        let mut edited = HashMap::new();
        let mut edits = Vec::new();
        for (file, wanted) in &work.files {
            let current = entries.get(file);
            if current == wanted.target.as_ref() {
                continue;
            }
            let recorded = |entry: Option<&Entry>| {
                entry.is_none_or(|entry| entry.is_file() && !unrecorded.contains(&entry.id))
            };
            let inside_other = site.nested.iter().any(|nested| {
                let file = path_from_bytes(file);
                file.starts_with(nested) || nested.starts_with(&file)
            });
            let ignored_file_present = || {
                current.is_none()
                    && Target::new(&base.workspace, file).is_none_or(|file| file.is_occupied())
            };
            let reason = if inside_other {
                Some(KeptReason::NotRecorded)
            } else if !recorded(current)
                || !recorded(wanted.target.as_ref())
                || ignored_file_present()
            {
                Some(KeptReason::ContentNotRecorded)
            } else {
                None
            };
            if let Some(reason) = reason {
                plan.preview.kept.push(kept(path, file, reason));
                continue;
            }
            edited.insert(
                file.as_slice(),
                wanted.edited || current != wanted.last.as_ref(),
            );
            edits.push((file, wanted.target.as_ref()));
        }
        if edits.is_empty() {
            return Ok(Vec::new());
        }
        let reverted = base.tree_with(&now, &edits)?;
        let raw = base.git_bytes(&diff_tree(&now, &reverted), None, false)?;
        for change in parse_changes(&raw) {
            plan.preview.files.push(PlannedFile {
                path: shown(path, &change.path),
                change: match (&change.before, &change.after) {
                    (None, _) => FileChange::Recreate,
                    (_, None) => FileChange::Delete,
                    _ => FileChange::Restore,
                },
                edited: edited.get(change.path.as_slice()).copied().unwrap_or(true),
            });
        }
        plan.sites.push(PlannedSite {
            path: path.to_owned(),
            key: work.key,
            site,
            now,
            reverted,
        });
        Ok(raw)
    }

    fn site(&self, workspace: Workspace<'_>, path: &str, key: &str) -> Result<Site, String> {
        let folder = folder_of(workspace.root, path)?;
        let repo = self.repository(workspace.project_id, key);
        open_shadow(&repo)?;
        let elsewhere = Path::new(path).is_absolute().then(|| {
            let recorded = folder.ancestors().find(|outer| {
                let reference = elsewhere_reference(workspace.thread_id, &outer.to_string_lossy());
                Base::bare(&repo)
                    .git(&["rev-parse", "--verify", "-q", &reference], false)
                    .is_ok()
            });
            recorded.unwrap_or(&folder).to_string_lossy().into_owned()
        });
        let root = elsewhere
            .clone()
            .unwrap_or_else(|| workspace.root.to_owned());
        let base = Base {
            index: index_path(&repo, &root),
            workspace: folder,
            objects: None,
            repo,
        };
        base.isolate()?;
        Ok(Site {
            nested: find_nested_repositories(&base.workspace)?,
            reference: match &elsewhere {
                Some(root) => elsewhere_reference(workspace.thread_id, root),
                None => own_reference(workspace.thread_id),
            },
            base,
            root,
        })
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
        summarize: false,
    };
    let commit = |tree: &str| {
        commit_snapshot(&planned.site.base, &checkout, tree, &Nested::default())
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

fn diff_tree<'a>(before: &'a str, after: &'a str) -> [&'a str; 8] {
    [
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        before,
        after,
    ]
}

fn changes(store: &Base, before: &str, after: &str) -> Result<Vec<Change>, String> {
    let raw = store.git_bytes(&diff_tree(before, after), None, false)?;
    Ok(parse_changes(&raw))
}

fn parse_changes(raw: &[u8]) -> Vec<Change> {
    let mut records = records(raw);
    let mut changes = Vec::new();
    while let (Some(change), Some(path)) = (records.next(), records.next()) {
        let change = String::from_utf8_lossy(change);
        let fields = change
            .trim_start_matches(':')
            .split(' ')
            .collect::<Vec<_>>();
        let [old_mode, new_mode, old_id, new_id, ..] = fields[..] else {
            continue;
        };
        let entry = |mode: &str, id: &str| {
            (mode != "000000").then(|| Entry {
                mode: mode.to_owned(),
                id: id.to_owned(),
            })
        };
        changes.push(Change {
            path: path.to_vec(),
            before: entry(old_mode, old_id),
            after: entry(new_mode, new_id),
        });
    }
    changes
}

fn entries(
    base: &Base,
    tree: &str,
    wanted: &BTreeMap<Vec<u8>, Wanted>,
) -> Result<HashMap<Vec<u8>, Entry>, String> {
    let listed = base.git_bytes(&["ls-tree", "-r", "-z", "--full-tree", tree], None, false)?;
    Ok(records(&listed)
        .filter_map(|record| {
            let tab = record.iter().position(|byte| *byte == b'\t')?;
            let path = &record[tab + 1..];
            if !wanted.contains_key(path) {
                return None;
            }
            let fields = String::from_utf8_lossy(&record[..tab]).into_owned();
            let mut fields = fields.split(' ');
            Some((
                path.to_vec(),
                Entry {
                    mode: fields.next()?.to_owned(),
                    id: fields.nth(1)?.to_owned(),
                },
            ))
        })
        .collect())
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

#[cfg(test)]
mod tests;
