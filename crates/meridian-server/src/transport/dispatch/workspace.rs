use crate::Runtime;
use crate::input::CreateProjectInput;
use crate::transport::dispatch::{answer, reply};
use crate::transport::requests::{ProjectDeleteInput, WorkspaceBranchInput, decode};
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
            reply(decode(params), |input: CreateProjectInput| {
                runtime.create_project(input)
            })
            .await
        }
        "project.list" => answer(runtime.list_projects()).await,
        "project.delete" => {
            reply(decode(params), |input: ProjectDeleteInput| {
                runtime.delete_project(input.project_id)
            })
            .await
        }
        "workspace.branch" => {
            reply(decode(params), |input: WorkspaceBranchInput| {
                runtime.workspace_branch(input.project_id, input.thread_id)
            })
            .await
        }
        "workspace.folders" => {
            reply(decode(params), |input: FolderQuery| runtime.folders(input)).await
        }
        "workspace.file" => {
            reply(decode(params), |input: WorkspaceFileInput| {
                runtime.workspace_file(input)
            })
            .await
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
