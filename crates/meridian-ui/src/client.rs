//! Background websocket client used by the native UI.

use futures_util::{SinkExt, StreamExt};
use meridian_core::domain::{
    InteractionMode, PermissionDecision, Project, RuntimeMode, Thread, ThreadState,
};
use meridian_core::ids::{MessageId, ProjectId, RuntimeRequestId, ThreadId};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput};
use meridian_store::StoredEvent;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::mpsc as std_mpsc;
use tokio::sync::mpsc as tokio_mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

#[derive(Clone, Debug)]
pub enum ClientUpdate {
    Connected,
    Error(String),
    Projects(Vec<Project>),
    Threads(Vec<Thread>),
    ThreadState(Box<ThreadState>),
    Events(Vec<StoredEvent>),
    Disconnected,
}

#[derive(Clone, Debug)]
pub enum ClientCommand {
    CreateProject {
        title: String,
        workspace_root: String,
    },
    CreateThread {
        project_id: ProjectId,
        title: String,
        provider_instance_id: String,
        model: Option<String>,
    },
    SelectThread(ThreadId),
    SendMessage {
        thread_id: ThreadId,
        text: String,
    },
    ResolvePermission {
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        decision: PermissionDecision,
    },
    Refresh,
    Shutdown,
}

pub struct UiClient {
    pub commands: tokio_mpsc::UnboundedSender<ClientCommand>,
    pub updates: std_mpsc::Receiver<ClientUpdate>,
}

impl UiClient {
    pub fn connect(server_url: String, master_token: String) -> Self {
        let (commands, command_rx) = tokio_mpsc::unbounded_channel();
        let (updates_tx, updates) = std_mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("failed to create UI client runtime");
            runtime.block_on(client_worker(
                server_url,
                master_token,
                command_rx,
                updates_tx,
            ));
        });
        Self { commands, updates }
    }
}

async fn client_worker(
    server_url: String,
    master_token: String,
    mut commands: tokio_mpsc::UnboundedReceiver<ClientCommand>,
    updates: std_mpsc::Sender<ClientUpdate>,
) {
    if let Err(error) =
        client_worker_result(server_url, master_token, &mut commands, &updates).await
    {
        let _ = updates.send(ClientUpdate::Error(error));
    }
    let _ = updates.send(ClientUpdate::Disconnected);
}

async fn client_worker_result(
    server_url: String,
    master_token: String,
    commands: &mut tokio_mpsc::UnboundedReceiver<ClientCommand>,
    updates: &std_mpsc::Sender<ClientUpdate>,
) -> Result<(), String> {
    let http_url = normalize_http_url(&server_url);
    let ticket = reqwest::Client::new()
        .post(format!("{http_url}/auth/tickets"))
        .bearer_auth(master_token)
        .send()
        .await
        .map_err(|error| format!("ticket request failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("ticket request rejected: {error}"))?
        .json::<Value>()
        .await
        .map_err(|error| format!("ticket response invalid: {error}"))?["ticket"]
        .as_str()
        .ok_or_else(|| "ticket response missing ticket".to_owned())?
        .to_owned();
    let ws_url = format!("{}/ws?ticket={ticket}", normalize_ws_url(&server_url));
    let (mut socket, _) = connect_async(ws_url)
        .await
        .map_err(|error| format!("websocket connect failed: {error}"))?;
    let _ = updates.send(ClientUpdate::Connected);

    let mut pending = HashMap::<String, String>::new();
    let mut next_id = 1_u64;
    send_rpc(
        &mut socket,
        &mut pending,
        &mut next_id,
        "project.list",
        json!({}),
    )
    .await?;
    send_rpc(
        &mut socket,
        &mut pending,
        &mut next_id,
        "thread.list",
        json!({}),
    )
    .await?;
    let mut selected_thread: Option<ThreadId> = None;

    loop {
        tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else { break };
                match command {
                    ClientCommand::CreateProject { title, workspace_root } => {
                        let input = CreateProjectInput { project_id: ProjectId::new(), title, workspace_root };
                        send_rpc(&mut socket, &mut pending, &mut next_id, "project.create", serde_json::to_value(input).map_err(|e| e.to_string())?).await?;
                    }
                    ClientCommand::CreateThread {
                        project_id,
                        title,
                        provider_instance_id,
                        model,
                    } => {
                        let input = CreateThreadInput {
                            thread_id: ThreadId::new(),
                            project_id,
                            title,
                            model_selection: meridian_core::domain::ModelSelection {
                                provider_instance_id,
                                model,
                                options: Default::default(),
                            },
                            runtime_mode: RuntimeMode::FullAccess,
                            interaction_mode: InteractionMode::Default,
                            branch: None,
                            worktree_path: None,
                            initial_message: None,
                        };
                        send_rpc(&mut socket, &mut pending, &mut next_id, "thread.create", serde_json::to_value(input).map_err(|e| e.to_string())?).await?;
                    }
                    ClientCommand::SelectThread(thread_id) => {
                        selected_thread = Some(thread_id.clone());
                        send_rpc(&mut socket, &mut pending, &mut next_id, "thread.get", json!({"thread_id": thread_id})).await?;
                    }
                    ClientCommand::SendMessage { thread_id, text } => {
                        let input = DispatchMessageInput { thread_id, message_id: MessageId::new(), text };
                        send_rpc(&mut socket, &mut pending, &mut next_id, "message.dispatch", serde_json::to_value(input).map_err(|e| e.to_string())?).await?;
                    }
                    ClientCommand::ResolvePermission { thread_id, request_id, decision } => {
                        send_rpc(&mut socket, &mut pending, &mut next_id, "permission.resolve", json!({
                            "thread_id": thread_id,
                            "request_id": request_id,
                            "decision": decision,
                        })).await?;
                    }
                    ClientCommand::Refresh => {
                        send_rpc(&mut socket, &mut pending, &mut next_id, "project.list", json!({})).await?;
                        send_rpc(&mut socket, &mut pending, &mut next_id, "thread.list", json!({})).await?;
                    }
                    ClientCommand::Shutdown => break,
                }
            }
            message = socket.next() => {
                let Some(message) = message else { break };
                let message = message.map_err(|error| format!("websocket read failed: {error}"))?;
                let Message::Text(text) = message else { continue };
                let envelope: meridian_server::transport::ServerEnvelope = serde_json::from_str(&text).map_err(|error| format!("invalid server envelope: {error}"))?;
                match envelope {
                    meridian_server::transport::ServerEnvelope::Response { id, result, error } => {
                        if let Some(error) = error {
                            let _ = updates.send(ClientUpdate::Error(error.message));
                            continue;
                        }
                        let method = pending.remove(&id).unwrap_or_default();
                        let result = result.unwrap_or(Value::Null);
                        match method.as_str() {
                            "project.list" => send_typed(updates, result, ClientUpdate::Projects)?,
                            "thread.list" => send_typed(updates, result, ClientUpdate::Threads)?,
                            "thread.get" => send_typed(updates, result, |state| ClientUpdate::ThreadState(Box::new(state)))?,
                            "project.create" | "thread.create" => {
                                send_rpc(&mut socket, &mut pending, &mut next_id, "project.list", json!({})).await?;
                                send_rpc(&mut socket, &mut pending, &mut next_id, "thread.list", json!({})).await?;
                            }
                            "message.dispatch" => {
                                if let Some(thread_id) = &selected_thread {
                                    send_rpc(&mut socket, &mut pending, &mut next_id, "thread.get", json!({"thread_id": thread_id})).await?;
                                }
                            }
                            _ => {}
                        }
                    }
                    meridian_server::transport::ServerEnvelope::Events { events } => {
                        let touches_selected = selected_thread.as_ref().is_some_and(|selected| {
                            events.iter().any(|event| event.event.thread_id == *selected)
                        });
                        let _ = updates.send(ClientUpdate::Events(events));
                        if touches_selected && let Some(thread_id) = &selected_thread {
                            send_rpc(&mut socket, &mut pending, &mut next_id, "thread.get", json!({"thread_id": thread_id})).await?;
                        }
                    }
                    meridian_server::transport::ServerEnvelope::ResyncRequired => {
                        if let Some(thread_id) = &selected_thread {
                            send_rpc(&mut socket, &mut pending, &mut next_id, "thread.get", json!({"thread_id": thread_id})).await?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

async fn send_rpc(
    socket: &mut (impl SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin),
    pending: &mut HashMap<String, String>,
    next_id: &mut u64,
    method: &str,
    params: Value,
) -> Result<(), String> {
    let id = format!("ui-{next_id}");
    *next_id += 1;
    pending.insert(id.clone(), method.to_owned());
    socket
        .send(Message::Text(
            json!({"id": id, "method": method, "params": params})
                .to_string()
                .into(),
        ))
        .await
        .map_err(|error| format!("websocket write failed: {error}"))
}

fn send_typed<T>(
    updates: &std_mpsc::Sender<ClientUpdate>,
    value: Value,
    wrap: impl FnOnce(T) -> ClientUpdate,
) -> Result<(), String>
where
    T: serde::de::DeserializeOwned,
{
    let typed = serde_json::from_value(value)
        .map_err(|error| format!("invalid response payload: {error}"))?;
    let _ = updates.send(wrap(typed));
    Ok(())
}

fn normalize_http_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("ws://") {
        format!("http://{rest}")
    } else if let Some(rest) = url.strip_prefix("wss://") {
        format!("https://{rest}")
    } else {
        url.trim_end_matches('/').to_owned()
    }
}

fn normalize_ws_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if let Some(rest) = url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else {
        url.trim_end_matches('/').to_owned()
    }
}
