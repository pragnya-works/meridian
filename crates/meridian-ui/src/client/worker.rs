use super::endpoints::{is_loopback, is_private_endpoint, issue_ticket, normalize_ws_url};
use super::offline::while_offline;
use super::protocol::{AgentChange, ClientCommand, ClientUpdate};
use super::{Connection, Notifier};
use crate::attachments::SelectedAttachment;
use futures_util::{SinkExt, StreamExt};
use meridian_core::ids::ThreadId;
use meridian_server::attachments::{AttachmentUpload, LIMITS, MAX_FILES, MAX_MESSAGE_BYTES};
use std::collections::HashSet;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::mpsc as tokio_mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};

const FIRST_RETRY: Duration = Duration::from_millis(250);
const SLOWEST_RETRY: Duration = Duration::from_secs(10);
const STEADY: Duration = Duration::from_secs(30);
const CONNECT_DEADLINE: Duration = Duration::from_secs(15);
const MAX_REMOTE_REPLY: usize = 128 * 1024 * 1024;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub(super) async fn client_worker(
    server_url: String,
    master_token: String,
    mut commands: tokio_mpsc::UnboundedReceiver<ClientCommand>,
    notifier: Notifier,
) {
    let private_connection =
        reqwest::Url::parse(&server_url).is_ok_and(|url| is_private_endpoint(&url));
    let mut deferred = HashSet::new();
    let mut retry = FIRST_RETRY;
    let mut first = true;
    loop {
        let attempt = connect(&server_url, &master_token);
        let attempted = if first {
            Some(attempt.await)
        } else {
            while_offline(&mut commands, &mut deferred, &notifier, attempt).await
        };
        let Some(attempted) = attempted else { break };
        let (lost, error) = match attempted {
            Ok(socket) => {
                let since = Instant::now();
                let ended = session(
                    socket,
                    private_connection,
                    &mut deferred,
                    &mut commands,
                    &notifier,
                );
                let Err(error) = ended.await else { break };
                if since.elapsed() >= STEADY {
                    retry = FIRST_RETRY;
                }
                (true, error)
            }
            Err(error) => (first, error),
        };
        first = false;
        if lost {
            notifier.send(ClientUpdate::Error(error));
            notifier.send(ClientUpdate::Disconnected);
        }
        let pause = tokio::time::sleep(retry);
        if while_offline(&mut commands, &mut deferred, &notifier, pause)
            .await
            .is_none()
        {
            break;
        }
        retry = (retry * 2).min(SLOWEST_RETRY);
    }
}

async fn connect(server_url: &str, master_token: &str) -> Result<Socket, String> {
    let attempt = async {
        let ticket = issue_ticket(server_url, master_token).await?;
        let ws_url = format!("{}/ws?ticket={ticket}", normalize_ws_url(server_url));
        let local = reqwest::Url::parse(server_url).is_ok_and(|url| is_loopback(&url));
        let limit = (!local).then_some(MAX_REMOTE_REPLY);
        let config = WebSocketConfig::default()
            .max_message_size(limit)
            .max_frame_size(limit);
        connect_async_with_config(ws_url, Some(config), false)
            .await
            .map(|(socket, _)| socket)
            .map_err(|error| format!("websocket connect failed: {error}"))
    };
    tokio::time::timeout(CONNECT_DEADLINE, attempt)
        .await
        .map_err(|_| "The server did not answer in time.".to_owned())?
}

async fn session(
    socket: Socket,
    private_connection: bool,
    deferred: &mut HashSet<ThreadId>,
    commands: &mut tokio_mpsc::UnboundedReceiver<ClientCommand>,
    notifier: &Notifier,
) -> Result<(), String> {
    let (sink, mut stream) = socket.split();
    let mut connection = Connection::new(sink);
    notifier.send(ClientUpdate::Connected);
    connection.refresh().await?;
    for thread_id in deferred.iter() {
        let command = ClientCommand::CloseTerminal(meridian_server::terminal::TerminalCloseInput {
            thread_id: thread_id.clone(),
        });
        connection
            .execute(command, private_connection, notifier)
            .await?;
    }
    deferred.clear();

    loop {
        tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else { break };
                if !private_connection && let Some(refusal) = needs_privacy(&command) {
                    notifier.send(refusal);
                    continue;
                }
                if !connection.execute(command, private_connection, notifier).await? {
                    break;
                }
            }
            message = stream.next() => {
                let Some(message) = message else {
                    return Err("The server closed the connection.".to_owned());
                };
                let message = message.map_err(|error| {
                    if matches!(error, tokio_tungstenite::tungstenite::Error::Capacity(_)) {
                        notifier.send(ClientUpdate::ResponseTooLarge);
                        return super::REMOTE_REPLY_TOO_LARGE.into();
                    }
                    format!("websocket read failed: {error}")
                })?;
                if let Message::Text(text) = message {
                    connection.receive(&text, notifier).await?;
                }
            }
        }
    }
    let _ = connection.socket.close().await;
    Ok(())
}

fn needs_privacy(command: &ClientCommand) -> Option<ClientUpdate> {
    Some(match command {
        ClientCommand::ResolveUserInput {
            input,
            secret: true,
        } => ClientUpdate::UserInputResolved {
            request_id: input.request_id.clone(),
            result: Err(
                "Connect over TLS or run Meridian locally to send a private answer.".into(),
            ),
        },
        ClientCommand::SaveAgent(draft)
            if !draft.env.is_empty() || !draft.mcp_servers.is_empty() =>
        {
            ClientUpdate::AgentsChanged {
                kind: AgentChange::Save,
                result: Err(
                    "Connect over TLS or run Meridian locally to save agent environment settings."
                        .into(),
                ),
            }
        }
        ClientCommand::OpenTerminal(input) => ClientUpdate::TerminalOpened {
            thread_id: input.thread_id.clone(),
            result: Err("Connect over TLS or run Meridian locally to use the terminal.".into()),
        },
        command if command.sends_api_key() => {
            let message = "Connect over TLS or run Meridian locally to send an API key.".into();
            match command {
                ClientCommand::TestCustomModel(_) => ClientUpdate::CustomModelTested(Err(message)),
                ClientCommand::UpdateCustomModel(_) => {
                    ClientUpdate::CustomModelUpdated(Err(message))
                }
                _ => ClientUpdate::CustomModelAdded(Err(message)),
            }
        }
        _ => return None,
    })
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
