use crate::attachments::SelectedAttachment;
use meridian_core::domain::{PermissionDecision, Project, Thread, ThreadState};
use meridian_core::git::PullRequestDraft;
use meridian_core::ids::{
    CheckpointId, CommandId, GitOperationId, MessageId, ProjectId, RunId, RuntimeRequestId,
    ThreadId, TurnItemId,
};
use meridian_core::revert::RevertPreview;
use meridian_provider::agents::{AgentDraft, AgentInventory, AgentProbe, AgentProbeInput};
use meridian_provider::{ModelOption, ProviderDescriptor};
use meridian_server::custom_models::{CustomModelEdit, CustomModelInput, SavedCustomModel};
use meridian_server::git::{DiffScope, GitDiff, GitStatus};
use meridian_server::terminal::{
    TerminalCloseInput, TerminalEvent, TerminalInput, TerminalOpenInput, TerminalResizeInput,
    TerminalSnapshot,
};
use meridian_server::transport::{ThreadForkInput, ThreadRewindInput, UserInputResolveInput};
use meridian_server::workspace_files::folders::FolderListing;
use meridian_server::{CreateThreadInput, UpdateThreadInput};
use meridian_store::{MessageMatches, StoredEvent};
use std::sync::Arc;

pub type Waker = Arc<dyn Fn() + Send + Sync>;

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
    pub size: [u32; 2],
}

#[derive(Clone, Debug)]
pub enum ClientUpdate {
    Connected,
    Error(String),
    ThreadRewound {
        thread_id: ThreadId,
        result: Result<(), String>,
    },
    ThreadForked {
        fork_id: ThreadId,
        result: Result<(), String>,
    },
    MessageSent {
        message_id: MessageId,
        result: Result<(), String>,
    },
    UserInputResolved {
        request_id: RuntimeRequestId,
        result: Result<(), String>,
    },
    SubAgentMessageSent {
        message_id: TurnItemId,
        result: Result<(), String>,
    },
    QueuedRunEdited {
        run_id: RunId,
        result: Result<(), String>,
    },
    Projects(Vec<Project>),
    ProjectCreationFailed {
        project_id: ProjectId,
        message: String,
    },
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
    MessagesFound {
        query: String,
        result: Result<MessageMatches, String>,
    },
    Folders {
        query: String,
        result: Result<FolderListing, String>,
    },
    WorkspaceFile {
        thread_id: ThreadId,
        path: String,
        result: Result<LoadedFile, String>,
    },
    Git {
        thread_id: ThreadId,
        reply: GitReply,
    },
    RevertPreview {
        checkpoint_id: CheckpointId,
        result: Result<Box<RevertPreview>, String>,
    },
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
    TerminalSyncRequired,
    ResyncRequired,
    ProviderChanged(String),
    Disconnected,
    ResponseTooLarge,
    ThreadActivity {
        thread_id: ThreadId,
        load_id: u64,
        state: Box<ThreadState>,
    },
    ThreadLoadFailed {
        thread_id: ThreadId,
        load_id: u64,
        message: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentChange {
    Reload,
    Save,
    Enable,
    Remove,
}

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
    ForkThread(ThreadForkInput),
    RewindThread(ThreadRewindInput),
    UndoRewind {
        rewind_id: CommandId,
        thread_id: ThreadId,
    },
    LoadActivity {
        thread_id: ThreadId,
        load_id: u64,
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
    ListFolders {
        query: String,
    },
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
        plan: String,
    },
    UndoRevert {
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
    },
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
    pub(super) fn sends_api_key(&self) -> bool {
        match self {
            Self::AddCustomModel(input) => !input.api_key.is_empty(),
            Self::TestCustomModel(edit) | Self::UpdateCustomModel(edit) => {
                edit.api_key.is_entered()
            }
            _ => false,
        }
    }
}
