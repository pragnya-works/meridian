use super::endpoints::encode;
use super::git::git_call;
use super::protocol::{AgentChange, ClientCommand};
use super::responses::Pending;
use super::{Connection, Notifier};
use futures_util::SinkExt;
use meridian_server::transport::{
    CheckpointInput, MessageSearchInput, RevertInput, SteerMessageInput, SubAgentInput,
    SubAgentMessageInput,
};
use meridian_server::workspace_files::folders::FolderQuery;
use meridian_server::{CreateProjectInput, DispatchMessageInput};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

impl<S> Connection<S>
where
    S: SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    pub(super) async fn execute(
        &mut self,
        command: ClientCommand,
        private_connection: bool,
        notifier: &Notifier,
    ) -> Result<bool, String> {
        match command {
            ClientCommand::ReloadAgents => {
                self.call(
                    "provider.reloadAgents",
                    json!({}),
                    Pending::Agents(AgentChange::Reload),
                )
                .await?;
            }
            ClientCommand::SaveAgent(draft) => {
                self.call(
                    "provider.saveAgent",
                    encode(draft)?,
                    Pending::Agents(AgentChange::Save),
                )
                .await?;
            }
            ClientCommand::SetAgentEnabled { id, enabled } => {
                self.call(
                    "provider.setAgentEnabled",
                    json!({ "id": id, "enabled": enabled }),
                    Pending::Agents(AgentChange::Enable),
                )
                .await?;
            }
            ClientCommand::RemoveAgent { id } => {
                self.call(
                    "provider.removeAgent",
                    json!({ "id": id }),
                    Pending::Agents(AgentChange::Remove),
                )
                .await?;
            }
            ClientCommand::ProbeAgent(input) => {
                self.call("provider.probeAgent", encode(input)?, Pending::AgentProbe)
                    .await?;
            }
            ClientCommand::AddCustomModel(input) => {
                self.call(
                    "provider.addCustomModel",
                    encode(input)?,
                    Pending::CustomModel,
                )
                .await?;
            }
            ClientCommand::TestCustomModel(input) => {
                self.call(
                    "provider.testCustomModel",
                    encode(input)?,
                    Pending::CustomModelTest,
                )
                .await?;
            }
            ClientCommand::ListCustomModels => {
                self.call(
                    "provider.listCustomModels",
                    json!({}),
                    Pending::ListCustomModels,
                )
                .await?;
            }
            ClientCommand::UpdateCustomModel(input) => {
                self.call(
                    "provider.updateCustomModel",
                    encode(input)?,
                    Pending::UpdateCustomModel,
                )
                .await?;
            }
            ClientCommand::CreateProject {
                project_id,
                title,
                workspace_root,
            } => {
                let input = CreateProjectInput {
                    project_id: project_id.clone(),
                    title,
                    workspace_root,
                };
                self.call(
                    "project.create",
                    encode(input)?,
                    Pending::ProjectCreated(project_id),
                )
                .await?;
            }
            ClientCommand::DeleteProject { project_id } => {
                self.call(
                    "project.delete",
                    json!({ "project_id": project_id }),
                    Pending::ProjectDeleted(project_id),
                )
                .await?;
            }
            ClientCommand::CreateThread(input, files) => {
                let pending = input
                    .initial_message
                    .as_ref()
                    .map_or(Pending::Ack("thread.create"), |message| {
                        Pending::Submit(message.message_id.clone())
                    });
                self.submit(
                    "thread.create",
                    *input,
                    pending,
                    files,
                    private_connection,
                    notifier,
                )
                .await?;
            }
            ClientCommand::UpdateThread(input) => {
                self.call(
                    "thread.update",
                    encode(*input)?,
                    Pending::Ack("thread.update"),
                )
                .await?;
            }
            ClientCommand::SetArchived {
                thread_id,
                archived,
            } => {
                let method = if archived {
                    "thread.archive"
                } else {
                    "thread.unarchive"
                };
                self.call(
                    method,
                    json!({ "thread_id": thread_id }),
                    Pending::Ack(method),
                )
                .await?;
            }
            ClientCommand::DeleteThread { thread_id } => {
                self.call(
                    "thread.delete",
                    json!({ "thread_id": thread_id }),
                    Pending::Ack("thread.delete"),
                )
                .await?;
            }
            ClientCommand::ForkThread(input) => {
                let pending = Pending::Fork(input.fork_id.clone());
                self.call("thread.fork", encode(input)?, pending).await?;
            }
            ClientCommand::RewindThread(input) => {
                let pending = Pending::Rewind(input.thread_id.clone());
                self.call("thread.rewind", encode(input)?, pending).await?;
            }
            ClientCommand::UndoRewind {
                thread_id,
                rewind_id,
            } => {
                self.call(
                    "thread.undo-rewind",
                    json!({ "thread_id": thread_id, "rewind_id": rewind_id }),
                    Pending::Rewind(thread_id),
                )
                .await?;
            }
            ClientCommand::LoadActivity { thread_id, load_id } => {
                self.call(
                    "thread.get",
                    json!({ "thread_id": thread_id }),
                    Pending::Activity(thread_id, load_id),
                )
                .await?;
            }
            ClientCommand::LoadThread { thread_id, load_id } => {
                self.call(
                    "thread.get",
                    json!({ "thread_id": thread_id }),
                    Pending::Thread(thread_id, load_id),
                )
                .await?;
            }
            ClientCommand::LoadWorkspaceBranch {
                project_id,
                thread_id,
                cwd,
            } => {
                self.call(
                    "workspace.branch",
                    json!({ "project_id": project_id, "thread_id": thread_id }),
                    Pending::WorkspaceBranch(cwd),
                )
                .await?;
            }
            ClientCommand::LoadWorkspaceFile { thread_id, path } => {
                self.call(
                    "workspace.file",
                    json!({ "thread_id": thread_id, "path": path }),
                    Pending::WorkspaceFile(thread_id, path),
                )
                .await?;
            }
            ClientCommand::ListFolders { query } => {
                let input = FolderQuery {
                    query: query.clone(),
                };
                self.call("workspace.folders", encode(input)?, Pending::Folders(query))
                    .await?;
            }
            ClientCommand::SearchMessages { query } => {
                let input = MessageSearchInput {
                    query: query.clone(),
                    limit: None,
                };
                self.call("message.search", encode(input)?, Pending::Search(query))
                    .await?;
            }
            ClientCommand::Git { thread_id, request } => {
                let (method, params, pending) = git_call(thread_id.clone(), request)?;
                self.call(method, params, Pending::Git(thread_id, pending))
                    .await?;
            }
            ClientCommand::PreviewRevert {
                thread_id,
                checkpoint_id,
            } => {
                self.call(
                    "checkpoint.preview-revert",
                    encode(CheckpointInput {
                        thread_id,
                        checkpoint_id: checkpoint_id.clone(),
                    })?,
                    Pending::RevertPreview(checkpoint_id),
                )
                .await?;
            }
            ClientCommand::RevertFiles {
                thread_id,
                checkpoint_id,
                plan,
            } => {
                self.call(
                    "checkpoint.revert",
                    encode(RevertInput {
                        thread_id,
                        checkpoint_id: checkpoint_id.clone(),
                        plan,
                    })?,
                    Pending::RevertRequested(checkpoint_id),
                )
                .await?;
            }
            ClientCommand::UndoRevert {
                thread_id,
                checkpoint_id,
            } => {
                self.call(
                    "checkpoint.undo-revert",
                    encode(CheckpointInput {
                        thread_id,
                        checkpoint_id,
                    })?,
                    Pending::Ack("undo revert"),
                )
                .await?;
            }
            ClientCommand::StopSubAgent { thread_id, item_id } => {
                self.call(
                    "sub-agent.stop",
                    encode(SubAgentInput { thread_id, item_id })?,
                    Pending::Ack("stop sub-agent"),
                )
                .await?;
            }
            ClientCommand::MessageSubAgent {
                thread_id,
                item_id,
                message_id,
                text,
            } => {
                self.call(
                    "sub-agent.message",
                    encode(SubAgentMessageInput {
                        thread_id,
                        item_id,
                        message_id: message_id.clone(),
                        text,
                    })?,
                    Pending::SubAgentMessage(message_id),
                )
                .await?;
            }
            ClientCommand::LoadModels {
                provider_instance_id,
                model,
                cwd,
            } => {
                self.call(
                    "provider.models",
                    json!({ "provider_instance_id": provider_instance_id, "cwd": cwd, "model": model }),
                    Pending::Models(provider_instance_id, model),
                )
                .await?;
            }
            ClientCommand::SendMessage {
                thread_id,
                message_id,
                text,
                files,
            } => {
                let input = DispatchMessageInput {
                    thread_id,
                    message_id,
                    text,
                };
                let pending = Pending::Submit(input.message_id.clone());
                self.submit(
                    "message.dispatch",
                    input,
                    pending,
                    files,
                    private_connection,
                    notifier,
                )
                .await?;
            }
            ClientCommand::SteerMessage {
                thread_id,
                target_run_id,
                message_id,
                text,
                files,
            } => {
                let input = SteerMessageInput {
                    message: DispatchMessageInput {
                        thread_id,
                        message_id: message_id.clone(),
                        text,
                    },
                    target_run_id,
                };
                self.submit(
                    "message.steer",
                    input,
                    Pending::Submit(message_id),
                    files,
                    private_connection,
                    notifier,
                )
                .await?;
            }
            ClientCommand::ResolvePermission {
                thread_id,
                request_id,
                decision,
            } => {
                self.call(
                    "permission.resolve",
                    json!({
                        "thread_id": thread_id,
                        "request_id": request_id,
                        "decision": decision,
                    }),
                    Pending::Ack("permission.resolve"),
                )
                .await?;
            }
            ClientCommand::ResolveUserInput { input, .. } => {
                let params = serde_json::to_value(&input)
                    .map_err(|_| "Could not encode the answer.".to_owned())?;
                self.call(
                    "user-input.resolve",
                    params,
                    Pending::UserInput(input.request_id),
                )
                .await?;
            }
            ClientCommand::InterruptRun { thread_id, run_id } => {
                self.call(
                    "run.interrupt",
                    json!({ "thread_id": thread_id, "run_id": run_id }),
                    Pending::Ack("run.interrupt"),
                )
                .await?;
            }
            ClientCommand::CancelQueuedRun { thread_id, run_id } => {
                self.call(
                    "run.cancel-queued",
                    json!({ "thread_id": thread_id, "run_id": run_id }),
                    Pending::Ack("run.cancel-queued"),
                )
                .await?;
            }
            ClientCommand::SteerQueuedRun {
                thread_id,
                run_id,
                target_run_id,
            } => {
                self.call("run.steer-queued", json!({ "thread_id": thread_id, "run_id": run_id, "target_run_id": target_run_id }), Pending::Ack("run.steer-queued")).await?;
            }
            ClientCommand::EditQueuedRun {
                thread_id,
                run_id,
                text,
            } => {
                self.call(
                    "run.edit-queued",
                    json!({ "thread_id": thread_id, "run_id": run_id, "text": text }),
                    Pending::QueueEdit(run_id),
                )
                .await?;
            }
            ClientCommand::ResumeQueue { thread_id } => {
                self.call(
                    "queue.resume",
                    json!({ "thread_id": thread_id }),
                    Pending::Ack("queue.resume"),
                )
                .await?;
            }
            ClientCommand::OpenTerminal(input) => {
                let thread_id = input.thread_id.clone();
                self.call(
                    "terminal.open",
                    encode(input)?,
                    Pending::TerminalOpen(thread_id),
                )
                .await?;
            }
            ClientCommand::TerminalInput(input) => {
                self.call(
                    "terminal.input",
                    encode(input)?,
                    Pending::Ack("terminal.input"),
                )
                .await?;
            }
            ClientCommand::ResizeTerminal(input) => {
                self.call(
                    "terminal.resize",
                    encode(input)?,
                    Pending::Ack("terminal.resize"),
                )
                .await?;
            }
            ClientCommand::CloseTerminal(input) => {
                self.call(
                    "terminal.close",
                    encode(input)?,
                    Pending::Ack("terminal.close"),
                )
                .await?;
            }
            ClientCommand::Refresh => self.refresh().await?,
            ClientCommand::Shutdown => return Ok(false),
        }
        self.refuse_oversized(notifier).await?;
        Ok(true)
    }
}
