//! Projects. They have no domain events, so every change to the list is
//! announced on its own for the clients that show it.

use crate::{CreateProjectInput, Runtime, RuntimeRequest, RuntimeResult};
use chrono::Utc;
use meridian_core::domain::Project;
use meridian_core::ids::ProjectId;
use tokio::sync::{oneshot, watch};

impl Runtime {
    pub async fn create_project(&self, input: CreateProjectInput) -> RuntimeResult<ProjectId> {
        let now = Utc::now();
        let project_id = input.project_id.clone();
        let project = Box::new(Project {
            id: input.project_id,
            title: input.title,
            workspace_root: input.workspace_root,
            created_at: now,
            updated_at: now,
            archived_at: None,
        });
        let (reply, answer) = oneshot::channel();
        self.ask(RuntimeRequest::UpsertProject { project, reply }, answer)
            .await?;
        self.announce_projects();
        Ok(project_id)
    }

    pub async fn get_project(&self, project_id: ProjectId) -> RuntimeResult<Option<Project>> {
        let (reply, answer) = oneshot::channel();
        self.ask(RuntimeRequest::GetProject { project_id, reply }, answer)
            .await
    }

    pub async fn list_projects(&self) -> RuntimeResult<Vec<Project>> {
        let (reply, answer) = oneshot::channel();
        self.ask(RuntimeRequest::ListProjects { reply }, answer)
            .await
    }

    /// Marked as changed whenever a project was added, edited or deleted.
    pub fn subscribe_project_changes(&self) -> watch::Receiver<()> {
        self.project_changes.subscribe()
    }

    pub(crate) fn announce_projects(&self) {
        self.project_changes.send_replace(());
    }
}
