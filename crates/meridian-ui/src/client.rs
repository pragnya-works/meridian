//! Background websocket client used by the native UI.
//!
//! The client owns one websocket on its own thread and translates between
//! typed UI commands and the server's JSON-RPC methods. It keeps no view
//! state: committed events are forwarded as they arrive and the UI folds them
//! into its own model.

use crate::attachments::SelectedAttachment;
use futures_util::{SinkExt, StreamExt};
use meridian_core::domain::{PermissionDecision, Project, Thread, ThreadState};
use meridian_core::git::PullRequestDraft;
use meridian_core::ids::{
    CheckpointId, GitOperationId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId,
    TurnItemId,
};
use meridian_core::revert::RevertPreview;
use meridian_provider::agents::{AgentDraft, AgentInventory, AgentProbe, AgentProbeInput};
use meridian_provider::{ModelOption, ProviderDescriptor};
use meridian_server::attachments::{AttachmentUpload, LIMITS, MAX_FILES, MAX_MESSAGE_BYTES};
use meridian_server::custom_models::{CustomModelEdit, CustomModelInput, SavedCustomModel};
use meridian_server::git::{DiffScope, GitDiff, GitStatus};
use meridian_server::terminal::{
    TerminalCloseInput, TerminalEvent, TerminalInput, TerminalOpenInput, TerminalResizeInput,
    TerminalSnapshot,
};
use meridian_server::transport::MessageSearchInput;
use meridian_server::transport::{
    CheckpointInput, GitCommitInput, GitDiffInput, GitDraftCommitInput, GitPullRequestInput,
    GitPushInput, RevertInput, ServerEnvelope, SteerMessageInput, SubAgentInput,
    SubAgentMessageInput, UserInputResolveInput, WithAttachments,
};
use meridian_server::workspace_files::WorkspaceFile;
use meridian_server::workspace_files::folders::{FolderListing, FolderQuery};
use meridian_server::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, UpdateThreadInput, WorkspaceBranch,
};
use meridian_store::MessageMatches;
use meridian_store::StoredEvent;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use tokio::sync::mpsc as tokio_mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

/// Called after every update is queued so the UI can repaint on demand
/// instead of polling.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// A workspace file as the inspector shows it. Images arrive decoded, so
/// the UI thread only uploads them.
#[derive(Clone, Debug)]
pub enum LoadedFile {
    Text {
        contents: String,
        truncated: bool,
    },
    Image {
        media_type: String,
        size: u64,
        image: Result<DecodedImage, &'static str>,
    },
    Unavailable(&'static str),
}

#[derive(Clone, Debug)]
pub struct DecodedImage {
    pub pixels: Arc<egui::ColorImage>,
    /// The original size; `pixels` may be scaled down.
    pub size: [u32; 2],
}

#[derive(Clone, Debug)]
pub enum ClientUpdate {
    Connected,
    Error(String),
    MessageSent {
        message_id: MessageId,
        result: Result<(), String>,
    },
    UserInputResolved {
        request_id: RuntimeRequestId,
        result: Result<(), String>,
    },
    /// Whether the server took a message for a sub-agent.
    SubAgentMessageSent {
        message_id: TurnItemId,
        result: Result<(), String>,
    },
    /// The server's answer to an edit of a queued follow-up.
    QueuedRunEdited {
        run_id: RunId,
        result: Result<(), String>,
    },
    Projects(Vec<Project>),
    ProjectCreationFailed {
        project_id: ProjectId,
        message: String,
    },
    /// The server deleted the project and every thread in it.
    ProjectDeleted(ProjectId),
    ProjectDeletionFailed {
        project_id: ProjectId,
        message: String,
    },
    Threads(Vec<Thread>),
    Providers(Vec<ProviderDescriptor>),
    CustomModelAdded(Result<String, String>),
    CustomModelTested(Result<(), String>),
    CustomModelsListed(Result<Vec<SavedCustomModel>, String>),
    CustomModelUpdated(Result<String, String>),
    AgentsChanged {
        kind: AgentChange,
        result: Result<AgentInventory, String>,
    },
    AgentProbed(Result<AgentProbe, String>),
    Models {
        provider_instance_id: String,
        model: Option<String>,
        result: Result<Vec<ModelOption>, String>,
    },
    ThreadState {
        thread_id: ThreadId,
        load_id: u64,
        state: Box<ThreadState>,
    },
    WorkspaceBranch {
        cwd: String,
        branch: Option<String>,
    },
    /// The server's answer to a [`ClientCommand::SearchMessages`] query.
    MessagesFound {
        query: String,
        result: Result<MessageMatches, String>,
    },
    /// The server's answer to a [`ClientCommand::ListFolders`] query.
    Folders {
        query: String,
        result: Result<FolderListing, String>,
    },
    WorkspaceFile {
        thread_id: ThreadId,
        path: String,
        result: Result<LoadedFile, String>,
    },
    /// A source-control read or request for one thread answered.
    Git {
        thread_id: ThreadId,
        reply: GitReply,
    },
    /// What taking back a turn's file changes would do.
    RevertPreview {
        checkpoint_id: CheckpointId,
        result: Result<Box<RevertPreview>, String>,
    },
    /// The server recorded the revert, or refused to.
    RevertRequested {
        checkpoint_id: CheckpointId,
        result: Result<(), String>,
    },
    Events(Vec<StoredEvent>),
    TerminalOpened {
        thread_id: ThreadId,
        result: Result<TerminalSnapshot, String>,
    },
    Terminal(TerminalEvent),
    /// Output was dropped for this connection; reopen the terminal view.
    TerminalSyncRequired,
    /// The server dropped events for this connection; cached state is stale.
    ResyncRequired,
    /// The provider's model catalog changed. Its descriptor is re-read too.
    ProviderChanged(String),
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentChange {
    Reload,
    Save,
    Enable,
    Remove,
}

/// Reads and writes on a thread's checkout.
#[derive(Clone, Debug)]
pub enum GitRequest {
    Status,
    Diff(DiffScope),
    DraftCommit {
        paths: Vec<String>,
    },
    DraftPullRequest,
    Commit {
        operation_id: GitOperationId,
        message: String,
        paths: Vec<String>,
        allow_default_branch: bool,
    },
    Push {
        operation_id: GitOperationId,
        allow_default_branch: bool,
    },
    CreatePullRequest {
        operation_id: GitOperationId,
        title: String,
        body: String,
        draft: bool,
    },
}

#[derive(Clone, Debug)]
pub enum GitReply {
    Status(Result<Box<GitStatus>, String>),
    Diff(DiffScope, Result<Box<GitDiff>, String>),
    CommitDraft(Result<String, String>),
    PullRequestDraft(Result<PullRequestDraft, String>),
    /// The server recorded the operation, or refused to.
    Requested {
        operation_id: GitOperationId,
        result: Result<(), String>,
    },
}

#[derive(Clone, Debug)]
pub enum ClientCommand {
    ReloadAgents,
    SaveAgent(AgentDraft),
    SetAgentEnabled {
        id: String,
        enabled: bool,
    },
    RemoveAgent {
        id: String,
    },
    ProbeAgent(AgentProbeInput),
    AddCustomModel(CustomModelInput),
    TestCustomModel(CustomModelEdit),
    ListCustomModels,
    UpdateCustomModel(CustomModelEdit),
    CreateProject {
        project_id: ProjectId,
        title: String,
        workspace_root: String,
    },
    DeleteProject {
        project_id: ProjectId,
    },
    CreateThread(Box<CreateThreadInput>, Vec<SelectedAttachment>),
    UpdateThread(Box<UpdateThreadInput>),
    SetArchived {
        thread_id: ThreadId,
        archived: bool,
    },
    DeleteThread {
        thread_id: ThreadId,
    },
    LoadThread {
        thread_id: ThreadId,
        load_id: u64,
    },
    LoadWorkspaceBranch {
        project_id: ProjectId,
        thread_id: Option<ThreadId>,
        cwd: String,
    },
    LoadWorkspaceFile {
        thread_id: ThreadId,
        path: String,
    },
    /// What a typed path names or completes to, for adding a project.
    ListFolders {
        query: String,
    },
    /// The threads that said what the words of `query` name.
    SearchMessages {
        query: String,
    },
    Git {
        thread_id: ThreadId,
        request: GitRequest,
    },
    PreviewRevert {
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
    },
    RevertFiles {
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
        /// From the preview the user confirmed.
        plan: String,
    },
    UndoRevert {
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
    },
    /// Stops the sub-agent that the tool call `item_id` launched.
    StopSubAgent {
        thread_id: ThreadId,
        item_id: TurnItemId,
    },
    MessageSubAgent {
        thread_id: ThreadId,
        item_id: TurnItemId,
        message_id: TurnItemId,
        text: String,
    },
    LoadModels {
        provider_instance_id: String,
        model: Option<String>,
        cwd: Option<String>,
    },
    SendMessage {
        thread_id: ThreadId,
        message_id: MessageId,
        text: String,
        files: Vec<SelectedAttachment>,
    },
    SteerMessage {
        thread_id: ThreadId,
        target_run_id: RunId,
        message_id: MessageId,
        text: String,
        files: Vec<SelectedAttachment>,
    },
    ResolvePermission {
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        decision: PermissionDecision,
    },
    ResolveUserInput {
        input: UserInputResolveInput,
        secret: bool,
    },
    InterruptRun {
        thread_id: ThreadId,
        run_id: RunId,
    },
    CancelQueuedRun {
        thread_id: ThreadId,
        run_id: RunId,
    },
    SteerQueuedRun {
        thread_id: ThreadId,
        run_id: RunId,
        target_run_id: RunId,
    },
    EditQueuedRun {
        thread_id: ThreadId,
        run_id: RunId,
        text: String,
    },
    ResumeQueue {
        thread_id: ThreadId,
    },
    OpenTerminal(TerminalOpenInput),
    TerminalInput(TerminalInput),
    ResizeTerminal(TerminalResizeInput),
    CloseTerminal(TerminalCloseInput),
    Refresh,
    Shutdown,
}

impl ClientCommand {
    /// Whether the command carries an API key, which only a private
    /// connection may send.
    fn sends_api_key(&self) -> bool {
        match self {
            Self::AddCustomModel(input) => !input.api_key.is_empty(),
            Self::TestCustomModel(edit) | Self::UpdateCustomModel(edit) => {
                edit.api_key.is_entered()
            }
            _ => false,
        }
    }
}

pub struct UiClient {
    commands: tokio_mpsc::UnboundedSender<ClientCommand>,
    pub updates: std_mpsc::Receiver<ClientUpdate>,
}

impl UiClient {
    pub fn connect(server_url: String, master_token: String, waker: Waker) -> Self {
        let (commands, command_rx) = tokio_mpsc::unbounded_channel();
        let (updates_tx, updates) = std_mpsc::sync_channel(UPDATE_BACKLOG);
        let notifier = Notifier {
            updates: updates_tx,
            waker,
        };
        let unstarted = notifier.clone();
        let worker = std::thread::Builder::new()
            .name("meridian-ui-client".to_owned())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        notifier.send(ClientUpdate::Error(format!(
                            "failed to start client runtime: {error}"
                        )));
                        notifier.send(ClientUpdate::Disconnected);
                        return;
                    }
                };
                runtime.block_on(client_worker(
                    server_url,
                    master_token,
                    command_rx,
                    notifier,
                ));
            });
        // The window still opens, saying why nothing in it can load.
        if let Err(error) = worker {
            unstarted.send(ClientUpdate::Error(format!(
                "failed to start the client thread: {error}"
            )));
            unstarted.send(ClientUpdate::Disconnected);
        }
        Self { commands, updates }
    }

    pub fn send(&self, command: ClientCommand) {
        let _ = self.commands.send(command);
    }
}

impl Drop for UiClient {
    fn drop(&mut self) {
        let _ = self.commands.send(ClientCommand::Shutdown);
    }
}

/// How many updates may wait for the UI thread. Terminal output arrives in
/// chunks of up to 16 KiB, so this caps the backlog at a few MiB.
const UPDATE_BACKLOG: usize = 256;

#[derive(Clone)]
struct Notifier {
    updates: std_mpsc::SyncSender<ClientUpdate>,
    waker: Waker,
}

impl Notifier {
    /// Blocks this client thread while the UI is behind. The websocket then
    /// stops being read, and the server's bounded channels apply their own
    /// overflow policy (`ResyncRequired`, `TerminalSyncRequired`) instead of
    /// the backlog growing here without limit.
    fn send(&self, update: ClientUpdate) {
        if self.updates.send(update).is_ok() {
            (self.waker)();
        }
    }
}

/// What a response id was issued for, so results can be routed by meaning
/// rather than by method name alone.
enum Pending {
    Projects(Option<ProjectId>),
    Threads,
    Providers,
    /// A provider list read because that provider's catalog changed. The
    /// change is announced only after the list is applied, so the model
    /// reload never runs ahead of the capabilities that go with it.
    ProvidersChanged(String),
    CustomModel,
    CustomModelTest,
    ListCustomModels,
    UpdateCustomModel,
    Agents(AgentChange),
    AgentProbe,
    Obsolete,
    Models(String, Option<String>),
    Thread(ThreadId, u64),
    WorkspaceBranch(String),
    Folders(String),
    Search(String),
    WorkspaceFile(ThreadId, String),
    ProjectCreated(ProjectId),
    ProjectDeleted(ProjectId),
    Submit(MessageId),
    UserInput(RuntimeRequestId),
    QueueEdit(RunId),
    TerminalOpen(ThreadId),
    Ack(&'static str),
    Git(ThreadId, GitPending),
    RevertPreview(CheckpointId),
    RevertRequested(CheckpointId),
    SubAgentMessage(TurnItemId),
}

struct Connection<S> {
    socket: S,
    pending: HashMap<String, Pending>,
    next_id: u64,
}

impl<S> Connection<S>
where
    S: SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    async fn call(&mut self, method: &str, params: Value, pending: Pending) -> Result<(), String> {
        let id = format!("ui-{}", self.next_id);
        self.next_id += 1;
        self.pending.insert(id.clone(), pending);
        self.socket
            .send(Message::Text(
                json!({"id": id, "method": method, "params": params})
                    .to_string()
                    .into(),
            ))
            .await
            .map_err(|error| format!("websocket write failed: {error}"))
    }

    async fn refresh(&mut self) -> Result<(), String> {
        self.call("project.list", json!({}), Pending::Projects(None))
            .await?;
        self.call("thread.list", json!({}), Pending::Threads)
            .await?;
        self.call("provider.list", json!({}), Pending::Providers)
            .await
    }

    async fn submit<T: serde::Serialize>(
        &mut self,
        method: &'static str,
        input: T,
        pending: Pending,
        files: Vec<SelectedAttachment>,
        private_connection: bool,
        notifier: &Notifier,
    ) -> Result<(), String> {
        if files.is_empty() {
            return self.call(method, encode(input)?, pending).await;
        }
        let attachments = if private_connection {
            read_attachments(files).await
        } else {
            Err("Connect over TLS or run Meridian locally to send attachments.".into())
        };
        let attachments = match attachments {
            Ok(attachments) => attachments,
            Err(error) => {
                if let Pending::Submit(message_id) = pending {
                    notifier.send(ClientUpdate::MessageSent {
                        message_id,
                        result: Err(error),
                    });
                } else {
                    notifier.send(ClientUpdate::Error(error));
                }
                return Ok(());
            }
        };
        // Older hosts ignore unknown parameters; a distinct method prevents
        // them from acknowledging a message after silently dropping its files.
        let method = format!("{method}-with-attachments");
        self.call(
            &method,
            encode(WithAttachments { input, attachments })?,
            pending,
        )
        .await
    }

    async fn execute(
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
        Ok(true)
    }

    async fn handle_response(
        &mut self,
        id: String,
        result: Option<Value>,
        error: Option<meridian_server::transport::WireError>,
        notifier: &Notifier,
    ) -> Result<(), String> {
        let Some(pending) = self.pending.remove(&id) else {
            if let Some(error) = error {
                notifier.send(ClientUpdate::Error(error.message));
            }
            return Ok(());
        };
        let result = match error {
            Some(error) => Err(error.message),
            None => Ok(result.unwrap_or(Value::Null)),
        };
        match (pending, result) {
            (Pending::TerminalOpen(thread_id), result) => {
                notifier.send(ClientUpdate::TerminalOpened {
                    thread_id,
                    result: result.and_then(decode),
                });
            }
            (Pending::CustomModel, result) => {
                let result = result.and_then(decode);
                let saved = result.is_ok();
                notifier.send(ClientUpdate::CustomModelAdded(result));
                if saved {
                    self.call("provider.list", json!({}), Pending::Providers)
                        .await?;
                }
            }
            (Pending::CustomModelTest, result) => {
                let result = result.and_then(|value| {
                    if value == Value::Bool(true) {
                        Ok(())
                    } else {
                        Err("Meridian did not confirm the connection test.".into())
                    }
                });
                notifier.send(ClientUpdate::CustomModelTested(result));
            }
            (Pending::ListCustomModels, result) => {
                notifier.send(ClientUpdate::CustomModelsListed(result.and_then(decode)));
            }
            (Pending::Agents(kind), result) => {
                let result = result.and_then(decode);
                let saved = result.is_ok();
                notifier.send(ClientUpdate::AgentsChanged { kind, result });
                if saved {
                    self.call("provider.list", json!({}), Pending::Providers)
                        .await?;
                }
            }
            (Pending::AgentProbe, result) => {
                notifier.send(ClientUpdate::AgentProbed(result.and_then(decode)));
            }
            (Pending::UpdateCustomModel, result) => {
                let result: Result<String, _> = result.and_then(decode);
                if let Ok(id) = &result {
                    // An earlier discovery can finish after the save response.
                    for pending in self.pending.values_mut() {
                        if matches!(pending, Pending::Models(provider, _) if provider == id) {
                            *pending = Pending::Obsolete;
                        }
                    }
                }
                let saved = result.is_ok();
                notifier.send(ClientUpdate::CustomModelUpdated(result));
                if saved {
                    // The display name may have changed.
                    self.call("provider.list", json!({}), Pending::Providers)
                        .await?;
                }
            }
            (Pending::Obsolete, _) => {}
            (Pending::Submit(message_id), result) => {
                notifier.send(ClientUpdate::MessageSent {
                    message_id,
                    result: result.map(|_| ()),
                });
            }
            (Pending::QueueEdit(run_id), result) => {
                notifier.send(ClientUpdate::QueuedRunEdited {
                    run_id,
                    result: result.map(|_| ()),
                });
            }
            (Pending::UserInput(request_id), result) => {
                notifier.send(ClientUpdate::UserInputResolved {
                    request_id,
                    result: result.map(|_| ()),
                });
            }
            (Pending::Models(provider_instance_id, model), result) => {
                let result = result.and_then(decode);
                notifier.send(ClientUpdate::Models {
                    provider_instance_id,
                    model,
                    result,
                });
            }
            (Pending::WorkspaceBranch(cwd), result) => {
                let branch = result
                    .and_then(decode::<Option<WorkspaceBranch>>)
                    .ok()
                    .flatten()
                    .filter(|workspace| workspace.cwd == cwd)
                    .map(|workspace| workspace.branch);
                notifier.send(ClientUpdate::WorkspaceBranch { cwd, branch });
            }
            (Pending::Folders(query), result) => {
                let result = result.and_then(decode);
                notifier.send(ClientUpdate::Folders { query, result });
            }
            (Pending::Search(query), result) => {
                let result = result.and_then(decode);
                notifier.send(ClientUpdate::MessagesFound { query, result });
            }
            (
                Pending::ProjectCreated(project_id) | Pending::Projects(Some(project_id)),
                Err(message),
            ) => {
                notifier.send(ClientUpdate::ProjectCreationFailed {
                    project_id,
                    message,
                });
            }
            (Pending::ProjectDeleted(project_id), Err(message)) => {
                notifier.send(ClientUpdate::ProjectDeletionFailed {
                    project_id,
                    message,
                });
            }
            (Pending::ProjectDeleted(project_id), Ok(_)) => {
                notifier.send(ClientUpdate::ProjectDeleted(project_id));
                self.call("project.list", json!({}), Pending::Projects(None))
                    .await?;
            }
            (Pending::WorkspaceFile(thread_id, path), result) => {
                let notifier = notifier.clone();
                tokio::task::spawn_blocking(move || {
                    let result = result
                        .and_then(decode::<WorkspaceFile>)
                        .map(crate::file_inspector::load);
                    notifier.send(ClientUpdate::WorkspaceFile {
                        thread_id,
                        path,
                        result,
                    });
                });
            }
            (Pending::Git(thread_id, pending), result) => {
                let notifier = notifier.clone();
                // A diff can be megabytes of JSON; decode it off this thread.
                tokio::task::spawn_blocking(move || {
                    let reply = match pending {
                        GitPending::Status => {
                            GitReply::Status(result.and_then(decode).map(Box::new))
                        }
                        GitPending::Diff(scope) => {
                            GitReply::Diff(scope, result.and_then(decode).map(Box::new))
                        }
                        GitPending::CommitDraft => GitReply::CommitDraft(result.and_then(decode)),
                        GitPending::PullRequestDraft => {
                            GitReply::PullRequestDraft(result.and_then(decode))
                        }
                        GitPending::Requested(operation_id) => GitReply::Requested {
                            operation_id,
                            result: result.map(drop),
                        },
                    };
                    notifier.send(ClientUpdate::Git { thread_id, reply });
                });
            }
            (Pending::RevertPreview(checkpoint_id), result) => {
                let result = result.and_then(decode).map(Box::new);
                notifier.send(ClientUpdate::RevertPreview {
                    checkpoint_id,
                    result,
                });
            }
            (Pending::RevertRequested(checkpoint_id), result) => {
                notifier.send(ClientUpdate::RevertRequested {
                    checkpoint_id,
                    result: result.map(drop),
                });
            }
            (Pending::SubAgentMessage(message_id), result) => {
                notifier.send(ClientUpdate::SubAgentMessageSent {
                    message_id,
                    result: result.map(drop),
                });
            }
            (pending, Err(message)) => {
                notifier.send(ClientUpdate::Error(format!(
                    "{}: {message}",
                    pending.describe()
                )));
            }
            (Pending::Projects(_), Ok(value)) => {
                notifier.send(ClientUpdate::Projects(decode(value)?))
            }
            (Pending::Threads, Ok(value)) => notifier.send(ClientUpdate::Threads(decode(value)?)),
            (Pending::Providers, Ok(value)) => {
                notifier.send(ClientUpdate::Providers(decode(value)?));
            }
            (Pending::ProvidersChanged(provider_instance_id), Ok(value)) => {
                notifier.send(ClientUpdate::Providers(decode(value)?));
                notifier.send(ClientUpdate::ProviderChanged(provider_instance_id));
            }
            (Pending::Thread(thread_id, load_id), Ok(value)) => {
                notifier.send(ClientUpdate::ThreadState {
                    thread_id,
                    load_id,
                    state: Box::new(decode(value)?),
                });
            }
            // Projects have no domain events, so the list is re-read instead.
            (Pending::ProjectCreated(project_id), Ok(_)) => {
                self.call(
                    "project.list",
                    json!({}),
                    Pending::Projects(Some(project_id)),
                )
                .await?;
            }
            (Pending::Ack(_), Ok(_)) => {}
        }
        Ok(())
    }
}

impl Pending {
    fn describe(&self) -> &'static str {
        match self {
            Self::Projects(_) => "project.list",
            Self::Threads => "thread.list",
            Self::Providers | Self::ProvidersChanged(_) => "provider.list",
            Self::CustomModel => "provider.addCustomModel",
            Self::CustomModelTest => "provider.testCustomModel",
            Self::ListCustomModels => "provider.listCustomModels",
            Self::UpdateCustomModel => "provider.updateCustomModel",
            Self::Agents(AgentChange::Reload) => "provider.reloadAgents",
            Self::Agents(AgentChange::Save) => "provider.saveAgent",
            Self::Agents(AgentChange::Enable) => "provider.setAgentEnabled",
            Self::Agents(AgentChange::Remove) => "provider.removeAgent",
            Self::AgentProbe => "provider.probeAgent",
            Self::Obsolete => "obsolete request",
            Self::Models(..) => "provider.models",
            Self::Thread(..) => "thread.get",
            Self::WorkspaceBranch(_) => "workspace.branch",
            Self::Folders(_) => "workspace.folders",
            Self::Search(_) => "search messages",
            Self::WorkspaceFile(..) => "workspace.file",
            Self::Git(..) => "git",
            Self::RevertPreview(_) | Self::RevertRequested(_) => "revert files",
            Self::SubAgentMessage(_) => "message sub-agent",
            Self::ProjectCreated(_) => "project.create",
            Self::ProjectDeleted(_) => "project.delete",
            Self::Submit(_) => "send message",
            Self::UserInput(_) => "answer question",
            Self::QueueEdit(_) => "edit queued message",
            Self::TerminalOpen(_) => "open terminal",
            Self::Ack(method) => method,
        }
    }
}

/// Which source-control answer a response carries.
enum GitPending {
    Status,
    Diff(DiffScope),
    CommitDraft,
    PullRequestDraft,
    Requested(GitOperationId),
}

fn git_call(
    thread_id: ThreadId,
    request: GitRequest,
) -> Result<(&'static str, Value, GitPending), String> {
    Ok(match request {
        GitRequest::Status => (
            "git.status",
            json!({ "thread_id": thread_id }),
            GitPending::Status,
        ),
        GitRequest::Diff(scope) => (
            "git.diff",
            encode(GitDiffInput { thread_id, scope })?,
            GitPending::Diff(scope),
        ),
        GitRequest::DraftCommit { paths } => (
            "git.draftCommit",
            encode(GitDraftCommitInput { thread_id, paths })?,
            GitPending::CommitDraft,
        ),
        GitRequest::DraftPullRequest => (
            "git.draftPullRequest",
            json!({ "thread_id": thread_id }),
            GitPending::PullRequestDraft,
        ),
        GitRequest::Commit {
            operation_id,
            message,
            paths,
            allow_default_branch,
        } => (
            "git.commit",
            encode(GitCommitInput {
                thread_id,
                operation_id: operation_id.clone(),
                message,
                paths,
                allow_default_branch,
            })?,
            GitPending::Requested(operation_id),
        ),
        GitRequest::Push {
            operation_id,
            allow_default_branch,
        } => (
            "git.push",
            encode(GitPushInput {
                thread_id,
                operation_id: operation_id.clone(),
                allow_default_branch,
            })?,
            GitPending::Requested(operation_id),
        ),
        GitRequest::CreatePullRequest {
            operation_id,
            title,
            body,
            draft,
        } => (
            "git.createPullRequest",
            encode(GitPullRequestInput {
                thread_id,
                operation_id: operation_id.clone(),
                title,
                body,
                draft,
            })?,
            GitPending::Requested(operation_id),
        ),
    })
}

async fn client_worker(
    server_url: String,
    master_token: String,
    mut commands: tokio_mpsc::UnboundedReceiver<ClientCommand>,
    notifier: Notifier,
) {
    if let Err(error) = run_connection(server_url, master_token, &mut commands, &notifier).await {
        notifier.send(ClientUpdate::Error(error));
    }
    notifier.send(ClientUpdate::Disconnected);
}

async fn run_connection(
    server_url: String,
    master_token: String,
    commands: &mut tokio_mpsc::UnboundedReceiver<ClientCommand>,
    notifier: &Notifier,
) -> Result<(), String> {
    let ticket = issue_ticket(&server_url, &master_token).await?;
    let ws_url = format!("{}/ws?ticket={ticket}", normalize_ws_url(&server_url));
    let private_connection =
        reqwest::Url::parse(&ws_url).is_ok_and(|url| is_private_endpoint(&url));
    let (socket, _) = connect_async(ws_url)
        .await
        .map_err(|error| format!("websocket connect failed: {error}"))?;
    let (sink, mut stream) = socket.split();
    let mut connection = Connection {
        socket: sink,
        pending: HashMap::new(),
        next_id: 1,
    };
    notifier.send(ClientUpdate::Connected);
    connection.refresh().await?;

    loop {
        tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else { break };
                if let ClientCommand::ResolveUserInput { input, secret: true } = &command
                    && !private_connection
                {
                    notifier.send(ClientUpdate::UserInputResolved {
                        request_id: input.request_id.clone(),
                        result: Err("Connect over TLS or run Meridian locally to send a private answer.".into()),
                    });
                    continue;
                }
                if let ClientCommand::SaveAgent(draft) = &command
                    && (!draft.env.is_empty() || !draft.mcp_servers.is_empty())
                    && !private_connection
                {
                    notifier.send(ClientUpdate::AgentsChanged {
                        kind: AgentChange::Save,
                        result: Err(
                            "Connect over TLS or run Meridian locally to save agent environment settings."
                                .into(),
                        ),
                    });
                    continue;
                }
                if let ClientCommand::OpenTerminal(input) = &command
                    && !private_connection
                {
                    notifier.send(ClientUpdate::TerminalOpened {
                        thread_id: input.thread_id.clone(),
                        result: Err("Connect over TLS or run Meridian locally to use the terminal.".into()),
                    });
                    continue;
                }
                if command.sends_api_key() && !private_connection {
                    let message = "Connect over TLS or run Meridian locally to send an API key.".into();
                    notifier.send(match command {
                        ClientCommand::TestCustomModel(_) => ClientUpdate::CustomModelTested(Err(message)),
                        ClientCommand::UpdateCustomModel(_) => ClientUpdate::CustomModelUpdated(Err(message)),
                        _ => ClientUpdate::CustomModelAdded(Err(message)),
                    });
                    continue;
                }
                if !connection.execute(command, private_connection, notifier).await? {
                    break;
                }
            }
            message = stream.next() => {
                let Some(message) = message else { break };
                let message = message.map_err(|error| format!("websocket read failed: {error}"))?;
                let Message::Text(text) = message else { continue };
                let envelope: ServerEnvelope = serde_json::from_str(&text)
                    .map_err(|error| format!("invalid server envelope: {error}"))?;
                match envelope {
                    ServerEnvelope::Response { id, result, error } => {
                        connection.handle_response(id, result, error, notifier).await?;
                    }
                    ServerEnvelope::Events { events } => notifier.send(ClientUpdate::Events(events)),
                    ServerEnvelope::ResyncRequired => notifier.send(ClientUpdate::ResyncRequired),
                    ServerEnvelope::Terminal { event } => notifier.send(ClientUpdate::Terminal(event)),
                    ServerEnvelope::TerminalSyncRequired => {
                        notifier.send(ClientUpdate::TerminalSyncRequired)
                    }
                    ServerEnvelope::ProviderChanged { provider_instance_id } => {
                        connection
                            .call(
                                "provider.list",
                                json!({}),
                                Pending::ProvidersChanged(provider_instance_id),
                            )
                            .await?;
                    }
                }
            }
        }
    }
    let _ = connection.socket.close().await;
    Ok(())
}

async fn read_attachments(files: Vec<SelectedAttachment>) -> Result<Vec<AttachmentUpload>, String> {
    tokio::time::timeout(
        std::time::Duration::from_secs(15),
        tokio::task::spawn_blocking(move || {
            if files.len() > MAX_FILES {
                return Err(LIMITS.into());
            }
            let mut remaining = MAX_MESSAGE_BYTES;
            files
                .iter()
                .map(|file| {
                    let (upload, size) = file.upload(remaining)?;
                    remaining -= size;
                    Ok(upload)
                })
                .collect()
        }),
    )
    .await
    .map_err(|_| "Reading attachments timed out. Try copying them to a local folder.".to_owned())?
    .map_err(|_| "Could not read the selected attachments.".to_owned())?
}

async fn issue_ticket(server_url: &str, master_token: &str) -> Result<String, String> {
    let response = reqwest::Client::new()
        .post(format!("{}/auth/tickets", normalize_http_url(server_url)))
        .bearer_auth(master_token)
        .send()
        .await
        .map_err(|error| format!("ticket request failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("ticket request rejected: {error}"))?
        .json::<Value>()
        .await
        .map_err(|error| format!("ticket response invalid: {error}"))?;
    response["ticket"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "ticket response missing ticket".to_owned())
}

fn encode(value: impl serde::Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| format!("invalid response payload: {error}"))
}

pub(crate) fn is_private_endpoint(url: &reqwest::Url) -> bool {
    matches!(url.scheme(), "https" | "wss")
        || (matches!(url.scheme(), "http" | "ws")
            && url.host_str().is_some_and(|host| {
                host.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
            }))
}

pub(crate) fn normalize_http_url(url: &str) -> String {
    let url = url.trim_end_matches('/');
    if let Some(rest) = url.strip_prefix("ws://") {
        format!("http://{rest}")
    } else if let Some(rest) = url.strip_prefix("wss://") {
        format!("https://{rest}")
    } else {
        url.to_owned()
    }
}

fn normalize_ws_url(url: &str) -> String {
    let url = url.trim_end_matches('/');
    if let Some(rest) = url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if let Some(rest) = url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else {
        url.to_owned()
    }
}

#[cfg(test)]
mod api_key_gate_tests {
    use super::*;
    use meridian_server::custom_models::ApiKey;

    #[test]
    fn only_commands_carrying_a_typed_key_need_a_private_connection() {
        let edit = |api_key| CustomModelEdit {
            api_key,
            ..CustomModelEdit::default()
        };
        for (command, sends) in [
            (
                ClientCommand::UpdateCustomModel(edit(ApiKey::Entered("k".into()))),
                true,
            ),
            (
                ClientCommand::TestCustomModel(edit(ApiKey::Entered("k".into()))),
                true,
            ),
            (
                ClientCommand::UpdateCustomModel(edit(ApiKey::Entered(String::new()))),
                false,
            ),
            (ClientCommand::UpdateCustomModel(edit(ApiKey::Saved)), false),
            (ClientCommand::TestCustomModel(edit(ApiKey::Keyless)), false),
            (
                ClientCommand::AddCustomModel(CustomModelInput {
                    api_key: "k".into(),
                    ..CustomModelInput::default()
                }),
                true,
            ),
            (
                ClientCommand::AddCustomModel(CustomModelInput::default()),
                false,
            ),
            (ClientCommand::ListCustomModels, false),
        ] {
            assert_eq!(command.sends_api_key(), sends, "{command:?}");
        }
    }
}
