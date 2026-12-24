use super::to_value;
use crate::Runtime;
use crate::input::CreateProjectInput;
use crate::transport::requests::{ProjectDeleteInput, WorkspaceBranchInput};
use crate::transport::wire::WireError;
use crate::workspace_files::WorkspaceFileInput;
use crate::workspace_files::folders::FolderQuery;
use serde_json::Value;

pub(super) async fn dispatch_workspace(
    runtime: &Runtime,
    method: &str,
    params: Value,
) -> Result<Value, WireError> {
    match method {
        "project.create" => {
            let input: CreateProjectInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let project_id = runtime
                .create_project(input)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(project_id).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "project.list" => {
            let projects = runtime.list_projects().await.map_err(WireError::internal)?;
            serde_json::to_value(projects).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "project.delete" => {
            let input: ProjectDeleteInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .delete_project(input.project_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "workspace.branch" => {
            let input: WorkspaceBranchInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .workspace_branch(input.project_id, input.thread_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "workspace.folders" => {
            let input: FolderQuery =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(runtime.folders(input).await.map_err(WireError::internal)?)
        }
        "workspace.file" => {
            let input: WorkspaceFileInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .workspace_file(input)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
