use super::elsewhere::Repository;
use super::staging::Base;
use super::{
    CheckpointStore, Turn, compaction, elsewhere_reference, index_path, locked, own_reference,
};
use meridian_core::ids::{ProjectId, ThreadId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub(super) type Deletions = Arc<Mutex<HashMap<ProjectId, usize>>>;

pub(super) struct Deletion {
    pending: Deletions,
    project: ProjectId,
}

impl Deletion {
    fn is_last(&self) -> bool {
        locked(&self.pending).get(&self.project) == Some(&1)
    }
}

impl Drop for Deletion {
    fn drop(&mut self) {
        let mut pending = locked(&self.pending);
        if let Some(count) = pending.get_mut(&self.project) {
            *count -= 1;
            if *count == 0 {
                pending.remove(&self.project);
            }
        }
    }
}

impl CheckpointStore {
    pub fn delete_thread(
        &self,
        project_id: &ProjectId,
        thread_id: &ThreadId,
        worktree_path: Option<&str>,
    ) -> Result<(), String> {
        let queued = self.queue_deletion(project_id);
        let lock = self.project_lock(project_id);
        let _guard = locked(&lock);
        let released = self.release_thread(project_id, thread_id, worktree_path, &queued);
        drop(queued);
        released
    }

    pub(super) fn queue_deletion(&self, project_id: &ProjectId) -> Deletion {
        *locked(&self.deletions)
            .entry(project_id.clone())
            .or_default() += 1;
        Deletion {
            pending: self.deletions.clone(),
            project: project_id.clone(),
        }
    }

    fn release_thread(
        &self,
        project_id: &ProjectId,
        thread_id: &ThreadId,
        worktree_path: Option<&str>,
        deletion: &Deletion,
    ) -> Result<(), String> {
        locked(&self.starts).remove(thread_id);
        let mut failures = vec![];
        for repo in self.repositories(project_id)? {
            if let Some(worktree) = worktree_path {
                let _ = std::fs::remove_file(index_path(&repo, worktree));
            }
            if let Err(error) = drop_references(&Base::bare(&repo), thread_id) {
                failures.push(format!("{}: {error}", repo.display()));
            }
        }
        if deletion.is_last() {
            for repo in self.repositories(project_id)? {
                if compaction::is_marked(&repo)
                    && !self.stopped()
                    && let Err(error) = compaction::compact(&repo, &|| self.stopped())
                {
                    failures.push(format!("{}: {error}", repo.display()));
                }
            }
        }
        self.tidy(project_id);
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }

    pub(super) fn retire_repository(
        &self,
        turn: &Turn<'_>,
        repository: &Repository,
    ) -> Result<(), String> {
        let reference = elsewhere_reference(turn.thread_id, &repository.path.to_string_lossy());
        for repo in self.repositories(turn.project_id)? {
            let base = Base::bare(&repo);
            let verify = ["rev-parse", "--verify", "-q", &reference];
            let Some(tip) = base.git_optional_stdout(&verify, false)? else {
                continue;
            };
            base.git(&["update-ref", &format!("{reference}-{tip}"), &tip], false)?;
            base.git(&["update-ref", "-d", &reference, &tip], false)?;
        }
        Ok(())
    }

    pub(super) fn tidy(&self, project_id: &ProjectId) {
        let project = self.root.join(project_id.as_str());
        if let Ok(entries) = std::fs::read_dir(project.join("nested")) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_dir(entry.path());
            }
        }
        let _ = std::fs::remove_dir(project.join("nested"));
        let _ = std::fs::remove_dir(&project);
    }
}

pub(super) fn is_retired(reference: &str) -> bool {
    reference
        .strip_prefix("refs/elsewhere/")
        .and_then(|rest| rest.rsplit('/').next())
        .is_some_and(|leaf| leaf.contains('-'))
}

fn drop_references(base: &Base, thread_id: &ThreadId) -> Result<(), String> {
    let own = own_reference(thread_id);
    let elsewhere = format!("refs/elsewhere/{}/", thread_id.as_str());
    let listed = base.git_stdout(&["for-each-ref", "--format=%(refname)"], false)?;
    let (held, others): (Vec<_>, Vec<_>) = listed.lines().partition(|name| {
        *name == own
            || name
                .strip_prefix(&elsewhere)
                .is_some_and(|leaf| !leaf.contains('/'))
    });
    if !held.is_empty() {
        compaction::mark(&base.repo);
    }
    for reference in held {
        base.git(&["update-ref", "-d", reference], false)?;
    }
    if others.is_empty() {
        std::fs::remove_dir_all(&base.repo).map_err(|error| error.to_string())
    } else {
        Ok(())
    }
}
