//! Permanent deletion of a project with every thread recorded in it.

use crate::{Runtime, RuntimeActor, RuntimeError, RuntimeRequest, RuntimeResult};
use chrono::Utc;
use meridian_core::ids::{CommandId, ProjectId, ThreadId};
use meridian_core::orchestration::{OrchestrationCommand, Orchestrator};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedProject {
    pub project_id: ProjectId,
    /// Every thread removed with the project, archived ones included.
    pub thread_ids: Vec<ThreadId>,
}

impl Runtime {
    /// Permanently deletes a project and all of its threads, archived or not,
    /// with their messages, attachments and file history. Managed worktrees
    /// are removed with any uncommitted changes; their branches stay. The
    /// project's own folder is never touched.
    ///
    /// Nothing is deleted while any thread still has a turn or a Git
    /// operation in progress. The deletion commits atomically.
    pub async fn delete_project(&self, project_id: ProjectId) -> RuntimeResult<DeletedProject> {
        let (reply, answer) = oneshot::channel();
        let deleted = self
            .ask(RuntimeRequest::DeleteProject { project_id, reply }, answer)
            .await?;
        for thread_id in &deleted.thread_ids {
            self.terminal.close(thread_id);
        }
        self.announce_projects();
        Ok(deleted)
    }
}

impl RuntimeActor {
    /// Runs on the actor, so no command for the project's threads, and no
    /// new thread for the project, can interleave with the decision.
    pub(crate) async fn delete_project(
        &mut self,
        project_id: ProjectId,
    ) -> RuntimeResult<DeletedProject> {
        if self.store.get_project(project_id.clone()).await?.is_none() {
            return Err(RuntimeError::ProjectNotFound);
        }
        // ponytail: reads every thread of the store and each project thread's
        // full state on the actor; fine for a rare user action, page it if
        // projects grow to thousands of long threads.
        let threads = self
            .store
            .list_threads()
            .await?
            .into_iter()
            .filter(|thread| thread.project_id == project_id);
        let now = Utc::now();
        let mut deletions = vec![];
        for thread in threads {
            let state = self.store.load_thread(thread.id.clone()).await?;
            let command = OrchestrationCommand::ProjectThreadDelete {
                command_id: CommandId::new(),
                thread_id: thread.id.clone(),
                project_id: project_id.clone(),
            };
            let decision = Orchestrator::decide(&state, &command, now).map_err(|reason| {
                RuntimeError::ProjectThreadBlocked {
                    title: thread.title.clone(),
                    reason,
                }
            })?;
            deletions.push((command, decision));
        }
        let thread_ids = deletions
            .iter()
            .map(|(command, _)| command.thread_id().clone())
            .collect::<Vec<_>>();
        let outcome = self
            .store
            .delete_project(project_id.clone(), deletions)
            .await?
            .ok_or(RuntimeError::ProjectNotFound)?;
        if !thread_ids.is_empty() {
            self.outbox_ready.notify_one();
            let committed = self
                .store
                .events_after(outcome.first_sequence - 1, thread_ids.len())
                .await?
                .into_iter()
                .filter(|event| event.sequence <= outcome.last_sequence)
                .collect::<Vec<_>>();
            let _ = self.notifications.send(committed);
        }
        Ok(DeletedProject {
            project_id,
            thread_ids,
        })
    }
}
