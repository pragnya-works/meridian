mod auth;
mod dispatch;
mod requests;
mod wire;

use crate::Runtime;
use auth::AuthState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use dispatch::dispatch_request;
use futures_util::{SinkExt, StreamExt};
use meridian_core::ids::MessageId;
pub use requests::{
    CheckpointInput, EditQueuedRunInput, EventsAfterInput, GitCommitInput, GitDiffInput,
    GitDraftCommitInput, GitPullRequestInput, GitPushInput, MessageSearchInput,
    PermissionResolveInput, ProjectDeleteInput, ProviderModelsInput, RevertInput,
    RunInterruptInput, SteerMessageInput, SteerQueuedRunInput, SubAgentInput, SubAgentMessageInput,
    ThreadForkInput, ThreadGetInput, ThreadRewindInput, UserInputResolveInput, UserInputResponse,
    WithAttachments,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
pub use wire::{ServerEnvelope, WireError, WireRequest};

const TICKET_TTL: Duration = Duration::from_secs(30);
pub const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;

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
    let mut changes = change_runtime.subscribe_provider_changes();
    let change_forwarder = tokio::spawn(async move {
        loop {
            let changed = match changes.recv().await {
                Ok(id) => vec![id],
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
