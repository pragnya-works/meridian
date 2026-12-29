use super::changes::{changes, diff_tree, entries, parse_changes};
use super::guard::Guard;
use super::{
    Plan, PlannedSite, Site, TurnSnapshot, Wanted, Work, Workspace, folder_of, kept, refuse_moved,
    shown,
};
use crate::checkpoint::files::{Entry, Target};
use crate::checkpoint::snapshot::{find_nested_repositories, open_shadow};
use crate::checkpoint::staging::{Base, path_from_bytes};
use crate::checkpoint::{CheckpointStore, elsewhere_reference, index_path, own_reference};
use meridian_core::domain::Checkpoint;
use meridian_core::revert::{
    FileChange, KeptFile, KeptReason, PlannedFile, RevertPreview, RevertStatus,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

impl CheckpointStore {
    pub(super) fn plan(
        &self,
        workspace: Workspace<'_>,
        turns: &[Checkpoint],
    ) -> Result<Plan, String> {
        refuse_moved(workspace, turns)?;
        let mut plan = Plan {
            preview: RevertPreview {
                plan: String::new(),
                turns: turns.len(),
                files: vec![],
                kept: vec![],
                unrecorded_turns: turns.iter().filter(|turn| turn.error.is_some()).count(),
                warnings: vec![],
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
        let mut warnings = BTreeSet::new();
        for (path, work) in work {
            let guarded = self.site(workspace, &path, &work.key).and_then(|site| {
                let store = Base::bare(&self.repository(workspace.project_id, &work.key));
                Guard::of(&store, &site, &work, &mut warnings).map(|guard| (site, guard))
            });
            let changes = match guarded {
                Ok((site, guard)) => {
                    serde_json::to_writer(&mut identity, &guard.now).map_err(|e| e.to_string())?;
                    self.plan_site(site, &path, work, &guard, &mut plan)?
                }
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
        plan.preview.warnings = warnings.into_iter().collect();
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
        serde_json::to_writer(&mut identity, &plan.preview).map_err(|e| e.to_string())?;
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
            let mut snapshots = turn.snapshots();
            snapshots.retain(|snapshot| snapshot.before != snapshot.after);
            steps.push((turn.created_at, Some(turn), snapshots));
            if let Some(revert) = &turn.revert
                && revert.status == RevertStatus::Reverted
            {
                steps.push((revert.requested_at, None, revert.repositories.clone()));
            }
        }
        steps.sort_by_key(|(at, _, _)| *at);

        let mut work = BTreeMap::<String, Work>::new();
        let mut recorded = BTreeMap::<String, Vec<TurnSnapshot>>::new();
        let mut unknown = BTreeSet::new();
        for (index, (_, turn, snapshots)) in steps.into_iter().enumerate() {
            let mut listed = turn
                .map(|turn| turn.files.iter().map(|file| &file.path).collect())
                .unwrap_or_else(HashSet::new);
            for snapshot in snapshots {
                let store = Base::bare(&self.repository(workspace.project_id, &snapshot.key));
                let changes = changes(&store, &snapshot.before, &snapshot.after)
                    .map_err(|_| "The snapshots of these turns are no longer there.".to_owned())?;
                if turn.is_some() {
                    recorded
                        .entry(snapshot.path.clone())
                        .or_default()
                        .push(TurnSnapshot {
                            index,
                            before: snapshot.before.clone(),
                            after: snapshot.after.clone(),
                        });
                }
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
                        turns: Vec::new(),
                    });
                    work.files
                        .entry(change.path)
                        .and_modify(|wanted| {
                            wanted.edited |= wanted.last != change.before;
                            wanted.last.clone_from(&change.after);
                        })
                        .or_insert_with(|| Wanted {
                            target: change.before,
                            last: change.after,
                            edited: false,
                            since: index,
                            before: snapshot.before.clone(),
                        });
                }
            }
            unknown.extend(listed.into_iter().cloned());
        }
        for (path, work) in &mut work {
            work.turns = recorded.remove(path).unwrap_or_default();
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
        guard: &Guard,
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
            let refused =
                guard.refuses(file, wanted.since, &wanted.before, wanted.target.is_none());
            let reason = if let Some(refused) = refused {
                Some(refused)
            } else if inside_other {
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
            head: guard.now.clone(),
            site,
            now,
            reverted,
        });
        Ok(raw)
    }

    pub(super) fn site(
        &self,
        workspace: Workspace<'_>,
        path: &str,
        key: &str,
    ) -> Result<Site, String> {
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
}
