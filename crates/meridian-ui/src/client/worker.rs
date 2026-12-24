use super::endpoints::{is_private_endpoint, issue_ticket, normalize_ws_url};
use super::protocol::{AgentChange, ClientCommand, ClientUpdate};
use super::responses::Pending;
use super::{Connection, Notifier};
use crate::attachments::SelectedAttachment;
use futures_util::{SinkExt, StreamExt};
use meridian_server::attachments::{AttachmentUpload, LIMITS, MAX_FILES, MAX_MESSAGE_BYTES};
use meridian_server::transport::ServerEnvelope;
use serde_json::json;
use std::collections::HashMap;
use tokio::sync::mpsc as tokio_mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

pub(super) async fn client_worker(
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

pub(super) async fn read_attachments(
    files: Vec<SelectedAttachment>,
) -> Result<Vec<AttachmentUpload>, String> {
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
