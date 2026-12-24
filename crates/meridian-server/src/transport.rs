//! Authenticated HTTP and WebSocket transport for runtime clients.

use crate::attachments::AttachmentUpload;
use crate::git::DiffScope;
use crate::workspace_files::WorkspaceFileInput;
use crate::workspace_files::folders::FolderQuery;
use crate::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime, RuntimeError,
    UpdateThreadInput,
};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use meridian_core::domain::PermissionDecision;
use meridian_core::git::GitAction;
use meridian_core::ids::{
    CheckpointId, GitOperationId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId,
    TurnItemId,
};
use meridian_core::search::MAX_QUERY_BYTES;
use meridian_core::user_input::Answers;
use meridian_store::StoredEvent;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

const TICKET_TTL: Duration = Duration::from_secs(30);
// A 20 MiB upload fits with base64 overhead and room for message text.
const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct TransportConfig {
    pub bind_addr: SocketAddr,
    pub auth_token: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("server task failed")]
    ServerTaskFailed,
}

pub struct TransportHandle {
    local_addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<Result<(), std::io::Error>>,
}

impl TransportHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub async fn shutdown(mut self) -> Result<(), TransportError> {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        match self.task.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(TransportError::Io(error)),
            Err(_) => Err(TransportError::ServerTaskFailed),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRequest {
    pub id: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEnvelope {
    Response {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<WireError>,
    },
    Events {
        events: Vec<StoredEvent>,
    },
    /// Something changed that no event told of; read everything again.
    ResyncRequired,
    /// The provider's descriptor or model catalog changed; read them again.
    ProviderChanged {
        provider_instance_id: String,
    },
    Terminal {
        event: crate::terminal::TerminalEvent,
    },
    /// Terminal output was dropped for this connection; open the terminal again.
    TerminalSyncRequired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireError {
    pub code: i64,
    pub message: String,
}

impl WireError {
    fn invalid_params(error: serde_json::Error) -> Self {
        Self {
            code: -32602,
            message: format!("invalid params: {error}"),
        }
    }

    fn method_not_found(method: &str) -> Self {
        Self {
            code: -32601,
            message: format!("method not found: {method}"),
        }
    }

    fn internal(error: RuntimeError) -> Self {
        Self {
            code: -32603,
            message: match error {
                RuntimeError::Provider(meridian_provider::ProviderError::Workspace(message)) => {
                    message
                }
                other => other.to_string(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadGetInput {
    pub thread_id: ThreadId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSearchInput {
    /// Words that a message must all contain.
    pub query: String,
    /// The most threads to name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDeleteInput {
    pub project_id: ProjectId,
}

#[derive(Deserialize)]
struct WorkspaceBranchInput {
    project_id: ProjectId,
    thread_id: Option<ThreadId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDiffInput {
    pub thread_id: ThreadId,
    pub scope: DiffScope,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDraftCommitInput {
    pub thread_id: ThreadId,
    /// The files the commit will include; empty means every change.
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCommitInput {
    pub thread_id: ThreadId,
    pub operation_id: GitOperationId,
    pub message: String,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub allow_default_branch: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitPushInput {
    pub thread_id: ThreadId,
    pub operation_id: GitOperationId,
    #[serde(default)]
    pub allow_default_branch: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitPullRequestInput {
    pub thread_id: ThreadId,
    pub operation_id: GitOperationId,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub draft: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointInput {
    pub thread_id: ThreadId,
    pub checkpoint_id: CheckpointId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevertInput {
    pub thread_id: ThreadId,
    pub checkpoint_id: CheckpointId,
    /// From the preview the user confirmed.
    pub plan: String,
}

/// Names a sub-agent by the tool call that launched it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubAgentInput {
    pub thread_id: ThreadId,
    pub item_id: TurnItemId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubAgentMessageInput {
    pub thread_id: ThreadId,
    pub item_id: TurnItemId,
    /// Chosen by the client, so sending a request again is safe.
    pub message_id: TurnItemId,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunInterruptInput {
    pub thread_id: ThreadId,
    pub run_id: RunId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SteerMessageInput {
    #[serde(flatten)]
    pub message: DispatchMessageInput,
    pub target_run_id: RunId,
}

#[derive(Serialize, Deserialize)]
pub struct WithAttachments<T> {
    #[serde(flatten)]
    pub input: T,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentUpload>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteerQueuedRunInput {
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub target_run_id: RunId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditQueuedRunInput {
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionResolveInput {
    pub thread_id: ThreadId,
    pub request_id: RuntimeRequestId,
    pub decision: PermissionDecision,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum UserInputResponse {
    Answer { answers: Answers },
    Skip,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserInputResolveInput {
    pub thread_id: ThreadId,
    pub request_id: RuntimeRequestId,
    #[serde(flatten)]
    pub response: UserInputResponse,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsAfterInput {
    pub after_sequence: i64,
    #[serde(default = "default_event_limit")]
    pub limit: usize,
}

fn default_event_limit() -> usize {
    500
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelsInput {
    pub provider_instance_id: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

struct AuthState {
    master_token: Option<String>,
    tickets: Mutex<HashMap<String, Instant>>,
}

impl AuthState {
    fn new(master_token: Option<String>) -> Self {
        Self {
            master_token,
            tickets: Mutex::new(HashMap::new()),
        }
    }

    fn bearer_valid(&self, headers: &HeaderMap) -> bool {
        let Some(master_token) = &self.master_token else {
            return true;
        };
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|token| constant_time_eq(token.as_bytes(), master_token.as_bytes()))
    }

    fn issue_ticket(&self) -> String {
        let ticket = uuid::Uuid::new_v4().simple().to_string();
        self.tickets
            .lock()
            .expect("auth ticket mutex poisoned")
            .insert(ticket.clone(), Instant::now() + TICKET_TTL);
        ticket
    }

    fn ticket_valid(&self, ticket: &str) -> bool {
        let mut tickets = self.tickets.lock().expect("auth ticket mutex poisoned");
        let now = Instant::now();
        tickets.retain(|_, expires| *expires > now);
        tickets.remove(ticket).is_some()
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |diff, (left, right)| diff | (left ^ right))
        == 0
}

#[derive(Clone)]
struct AppState {
    runtime: Runtime,
    auth: Arc<AuthState>,
}

#[derive(Deserialize)]
struct WsQuery {
    ticket: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AttachmentReadInput {
    pub message_id: MessageId,
    pub index: usize,
}

pub async fn serve(
    runtime: Runtime,
    config: TransportConfig,
) -> Result<TransportHandle, TransportError> {
    let state = AppState {
        runtime,
        auth: Arc::new(AuthState::new(config.auth_token)),
    };
    let app = Router::new()
        .route("/health", get(health))
        .route("/auth/tickets", post(issue_ticket))
        .route("/attachments", get(read_attachment))
        .route("/ws", get(ws_handler))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    let local_addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await
    });
    Ok(TransportHandle {
        local_addr,
        shutdown: Some(shutdown_tx),
        task,
    })
}

async fn health() -> &'static str {
    "ok"
}

async fn read_attachment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(input): Query<AttachmentReadInput>,
) -> Response {
    if !state.auth.bearer_valid(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match state
        .runtime
        .read_attachment(input.message_id, input.index)
        .await
    {
        Ok(Some(bytes)) => (
            [
                ("content-type", "application/octet-stream"),
                ("cache-control", "no-store"),
                ("content-disposition", "attachment"),
                ("x-content-type-options", "nosniff"),
            ],
            bytes,
        )
            .into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn issue_ticket(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !state.auth.bearer_valid(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(serde_json::json!({ "ticket": state.auth.issue_ticket() })).into_response()
}

async fn ws_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let ticket_valid = query
        .ticket
        .as_deref()
        .is_some_and(|ticket| state.auth.ticket_valid(ticket));
    if !ticket_valid && !state.auth.bearer_valid(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.max_message_size(MAX_REQUEST_BYTES)
        .max_frame_size(MAX_REQUEST_BYTES)
        .on_upgrade(move |socket| handle_socket(socket, state.runtime))
}

async fn handle_socket(socket: WebSocket, runtime: Runtime) {
    let (mut socket_sender, mut socket_receiver) = socket.split();
    let (outbound, mut outbound_rx) = mpsc::channel::<ServerEnvelope>(512);

    let writer = tokio::spawn(async move {
        while let Some(envelope) = outbound_rx.recv().await {
            let Ok(text) = serde_json::to_string(&envelope) else {
                continue;
            };
            if socket_sender
                .send(Message::Text(text.into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });

    let event_outbound = outbound.clone();
    let mut events = runtime.subscribe_events();
    let mut project_changes = runtime.subscribe_project_changes();
    let event_forwarder = tokio::spawn(async move {
        loop {
            let envelope = tokio::select! {
                batch = events.recv() => match batch {
                    Ok(events) => ServerEnvelope::Events { events },
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        ServerEnvelope::ResyncRequired
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                // No event tells of a project, so what the client has is stale.
                changed = project_changes.changed() => match changed {
                    Ok(()) => ServerEnvelope::ResyncRequired,
                    Err(_) => break,
                },
            };
            if event_outbound.send(envelope).await.is_err() {
                break;
            }
        }
    });

    let change_outbound = outbound.clone();
    let change_runtime = runtime.clone();
    // Subscribe before reading requests, so no change after the first reply is missed.
    let mut changes = change_runtime.subscribe_provider_changes();
    let change_forwarder = tokio::spawn(async move {
        loop {
            let changed = match changes.recv().await {
                Ok(id) => vec![id],
                // Some were dropped, so any provider may have changed.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => change_runtime
                    .providers()
                    .into_iter()
                    .map(|provider| provider.instance_id)
                    .collect(),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            for provider_instance_id in changed {
                if change_outbound
                    .send(ServerEnvelope::ProviderChanged {
                        provider_instance_id,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    });

    let terminal_outbound = outbound.clone();
    let mut terminal_events = runtime.terminal_events();
    let terminal_forwarder = tokio::spawn(async move {
        loop {
            match terminal_events.recv().await {
                Ok(event) => {
                    if terminal_outbound
                        .send(ServerEnvelope::Terminal { event })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    // The client reopens from a fresh snapshot, so the rest of
                    // the backlog is stale. Skipping it sends one notice per
                    // overflow instead of one per lap of the ring buffer.
                    terminal_events = terminal_events.resubscribe();
                    if terminal_outbound
                        .send(ServerEnvelope::TerminalSyncRequired)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let mut background_requests = tokio::task::JoinSet::new();
    while let Some(message) = socket_receiver.next().await {
        while background_requests.try_join_next().is_some() {}
        let Ok(message) = message else {
            break;
        };
        let text = match message {
            Message::Text(text) => text,
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) | Message::Binary(_) => continue,
        };
        let response = match serde_json::from_str::<WireRequest>(&text) {
            Ok(request)
                if matches!(
                    request.method.as_str(),
                    "provider.models"
                        | "provider.testCustomModel"
                        | "workspace.branch"
                        | "git.status"
                        | "git.diff"
                        | "git.draftCommit"
                        | "git.draftPullRequest"
                        | "message.search"
                ) =>
            {
                // Let Send and Stop pass slow lookups.
                if background_requests.len() >= 4 {
                    ServerEnvelope::Response {
                        id: request.id,
                        result: None,
                        error: Some(WireError {
                            code: -32000,
                            message: "Too many background requests in progress".to_owned(),
                        }),
                    }
                } else {
                    let runtime = runtime.clone();
                    let outbound = outbound.clone();
                    background_requests.spawn(async move {
                        let response = handle_request(&runtime, request).await;
                        let _ = outbound.send(response).await;
                    });
                    continue;
                }
            }
            Ok(request) => handle_request(&runtime, request).await,
            Err(_) => ServerEnvelope::Response {
                id: String::new(),
                result: None,
                error: Some(WireError {
                    code: -32600,
                    message: "Invalid request JSON.".into(),
                }),
            },
        };
        if outbound.send(response).await.is_err() {
            break;
        }
    }

    event_forwarder.abort();
    change_forwarder.abort();
    terminal_forwarder.abort();
    writer.abort();
}

fn decode_submission<T: serde::de::DeserializeOwned>(
    params: Value,
) -> Result<WithAttachments<T>, WireError> {
    // Deserialization errors can include the original data-bearing string.
    serde_json::from_value(params).map_err(|_| WireError {
        code: -32602,
        message: "Invalid message or attachment parameters.".into(),
    })
}

async fn handle_request(runtime: &Runtime, request: WireRequest) -> ServerEnvelope {
    let result = dispatch_request(runtime, &request.method, request.params).await;
    let (result, error) = match result {
        Ok(result) => (Some(result), None),
        Err(error) => (None, Some(error)),
    };
    ServerEnvelope::Response {
        id: request.id,
        result,
        error,
    }
}

async fn dispatch_request(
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
        "git.status" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .git_status(input.thread_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.diff" => {
            let input: GitDiffInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .git_diff(input.thread_id, input.scope)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.draftCommit" => {
            let input: GitDraftCommitInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .draft_commit_message(input.thread_id, input.paths)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.draftPullRequest" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .draft_pull_request(input.thread_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.commit" => {
            let input: GitCommitInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let action = GitAction::Commit {
                message: input.message,
                paths: input.paths,
            };
            to_value(
                runtime
                    .request_git_operation(
                        input.thread_id,
                        input.operation_id,
                        action,
                        input.allow_default_branch,
                    )
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.push" => {
            let input: GitPushInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .request_git_operation(
                        input.thread_id,
                        input.operation_id,
                        GitAction::Push,
                        input.allow_default_branch,
                    )
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "git.createPullRequest" => {
            let input: GitPullRequestInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let action = GitAction::CreatePullRequest {
                title: input.title,
                body: input.body,
                draft: input.draft,
            };
            to_value(
                runtime
                    .request_git_operation(input.thread_id, input.operation_id, action, false)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "checkpoint.preview-revert" => {
            let input: CheckpointInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .preview_revert(input.thread_id, input.checkpoint_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "checkpoint.revert" => {
            let input: RevertInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .revert_files(input.thread_id, input.checkpoint_id, input.plan)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "checkpoint.undo-revert" => {
            let input: CheckpointInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .undo_revert(input.thread_id, input.checkpoint_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "sub-agent.stop" => {
            let input: SubAgentInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .stop_sub_agent(input.thread_id, input.item_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "sub-agent.message" => {
            let input: SubAgentMessageInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .message_sub_agent(input.thread_id, input.item_id, input.message_id, input.text)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "thread.create" | "thread.create-with-attachments" => {
            let input: WithAttachments<CreateThreadInput> = decode_submission(params)?;
            let accepted = runtime
                .create_thread_with_attachments(input.input, input.attachments)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "thread.get" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let state = runtime
                .load_thread(input.thread_id)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(state).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "thread.update" => {
            let input: UpdateThreadInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .update_thread(input)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "thread.archive" | "thread.unarchive" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .set_thread_archived(input.thread_id, method == "thread.archive")
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "thread.delete" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .delete_thread(input.thread_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "message.search" => {
            let input: MessageSearchInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            if input.query.len() > MAX_QUERY_BYTES {
                return Err(WireError {
                    code: -32602,
                    message: format!("a search takes at most {MAX_QUERY_BYTES} bytes"),
                });
            }
            to_value(
                runtime
                    .search_messages(&input.query, input.limit)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "thread.list" => {
            let threads = runtime.list_threads().await.map_err(WireError::internal)?;
            serde_json::to_value(threads).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "message.dispatch" | "message.dispatch-with-attachments" => {
            let input: WithAttachments<DispatchMessageInput> = decode_submission(params)?;
            let accepted = runtime
                .dispatch_message_with_attachments(input.input, None, input.attachments)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "message.steer" | "message.steer-with-attachments" => {
            let input: WithAttachments<SteerMessageInput> = decode_submission(params)?;
            let accepted = runtime
                .dispatch_message_with_attachments(
                    input.input.message,
                    Some(input.input.target_run_id),
                    input.attachments,
                )
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "permission.resolve" => {
            let input: PermissionResolveInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let accepted = runtime
                .resolve_permission(input.thread_id, input.request_id, input.decision)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "user-input.resolve" => {
            let input: UserInputResolveInput =
                serde_json::from_value(params).map_err(|_| WireError {
                    code: -32602,
                    message: "Invalid question response.".into(),
                })?;
            let answers = match input.response {
                UserInputResponse::Answer { answers } => Some(answers),
                UserInputResponse::Skip => None,
            };
            let accepted = runtime
                .resolve_user_input(input.thread_id, input.request_id, answers)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "run.interrupt" | "run.cancel-queued" => {
            let input: RunInterruptInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let accepted = if method == "run.cancel-queued" {
                runtime
                    .cancel_queued_run(input.thread_id, input.run_id)
                    .await
            } else {
                runtime.interrupt_run(input.thread_id, input.run_id).await
            }
            .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "queue.resume" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let accepted = runtime
                .resume_queue(input.thread_id)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "run.steer-queued" => {
            let input: SteerQueuedRunInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let accepted = runtime
                .steer_queued_run(input.thread_id, input.run_id, input.target_run_id)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "run.edit-queued" => {
            let input: EditQueuedRunInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let accepted = runtime
                .edit_queued_run(input.thread_id, input.run_id, input.text)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "terminal.open" => {
            let input: crate::terminal::TerminalOpenInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .open_terminal(input)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "terminal.input" => {
            let input: crate::terminal::TerminalInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            runtime.terminal_input(input).map_err(WireError::internal)?;
            Ok(Value::Bool(true))
        }
        "terminal.resize" => {
            let input: crate::terminal::TerminalResizeInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            runtime
                .resize_terminal(input)
                .map_err(WireError::internal)?;
            Ok(Value::Bool(true))
        }
        "terminal.close" => {
            let input: crate::terminal::TerminalCloseInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            runtime.close_terminal(input.thread_id);
            Ok(Value::Bool(true))
        }
        "events.after" => {
            let input: EventsAfterInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let events = runtime
                .events_after(input.after_sequence, input.limit)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(events).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "provider.list" => to_value(runtime.providers()),
        "provider.listAgents" => {
            to_value(runtime.list_agents().await.map_err(WireError::internal)?)
        }
        "provider.reloadAgents" => {
            to_value(runtime.reload_agents().await.map_err(WireError::internal)?)
        }
        "provider.saveAgent" => {
            let draft = serde_json::from_value(params).map_err(|_| WireError {
                code: -32602,
                message: "Invalid agent settings.".into(),
            })?;
            to_value(
                runtime
                    .save_agent(draft)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "provider.setAgentEnabled" => {
            let input: meridian_provider::agents::SetAgentEnabled = serde_json::from_value(params)
                .map_err(|_| WireError {
                    code: -32602,
                    message: "Invalid agent settings.".into(),
                })?;
            to_value(
                runtime
                    .set_agent_enabled(&input.id, input.enabled)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "provider.removeAgent" => {
            let input: meridian_provider::agents::RemoveAgent = serde_json::from_value(params)
                .map_err(|_| WireError {
                    code: -32602,
                    message: "Invalid agent settings.".into(),
                })?;
            to_value(
                runtime
                    .remove_agent(&input.id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "provider.probeAgent" => {
            let input: meridian_provider::agents::AgentProbeInput = serde_json::from_value(params)
                .map_err(|_| WireError {
                    code: -32602,
                    message: "Invalid agent settings.".into(),
                })?;
            to_value(runtime.probe_agent(&input).map_err(WireError::internal)?)
        }
        "provider.listCustomModels" => to_value(
            runtime
                .list_custom_models()
                .await
                .map_err(WireError::internal)?,
        ),
        "provider.addCustomModel" => to_value(
            runtime
                .add_custom_model(custom_model_params(params)?)
                .await
                .map_err(WireError::internal)?,
        ),
        "provider.updateCustomModel" => to_value(
            runtime
                .update_custom_model(custom_model_params(params)?)
                .await
                .map_err(WireError::internal)?,
        ),
        "provider.testCustomModel" => {
            runtime
                .test_custom_model(custom_model_params(params)?)
                .await
                .map_err(WireError::internal)?;
            Ok(Value::Bool(true))
        }
        "provider.models" => {
            let input: ProviderModelsInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let cwd = input
                .cwd
                .unwrap_or_else(|| std::env::temp_dir().display().to_string());
            let models = runtime
                .provider_models(&input.provider_instance_id, &cwd, input.model.as_deref())
                .await
                .map_err(WireError::internal)?;
            to_value(models)
        }
        _ => Err(WireError::method_not_found(method)),
    }
}

/// Decodes custom-model settings without echoing them, since they can
/// carry an API key.
fn custom_model_params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, WireError> {
    serde_json::from_value(params).map_err(|_| WireError {
        code: -32602,
        message: "Invalid custom-model settings.".into(),
    })
}

fn to_value(value: impl Serialize) -> Result<Value, WireError> {
    serde_json::to_value(value).map_err(|error| WireError {
        code: -32603,
        message: error.to_string(),
    })
}
