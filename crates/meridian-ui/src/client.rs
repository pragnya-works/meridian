#[cfg(test)]
mod api_key_gate_tests;
#[cfg(test)]
mod connection_tests;
mod endpoints;
mod execute;
mod git;
mod offline;
mod protocol;
mod receive;
mod responses;
mod worker;

use crate::attachments::SelectedAttachment;
use endpoints::encode;
pub(crate) use endpoints::{is_private_endpoint, normalize_http_url};
use futures_util::SinkExt;
use meridian_server::transport::{MAX_REQUEST_BYTES, WithAttachments};
pub use protocol::{
    AgentChange, ClientCommand, ClientUpdate, DecodedImage, GitReply, GitRequest, LoadedFile, Waker,
};
use responses::Pending;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::mpsc as std_mpsc;
use tokio::sync::mpsc as tokio_mpsc;
use tokio_tungstenite::tungstenite::Message;
use worker::{client_worker, read_attachments};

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

pub(crate) const REMOTE_REPLY_TOO_LARGE: &str =
    "The remote server sent more than 128 MiB. Open this thread locally.";

const UPDATE_BACKLOG: usize = 256;

#[derive(Clone)]
struct Notifier {
    updates: std_mpsc::SyncSender<ClientUpdate>,
    waker: Waker,
}

impl Notifier {
    fn send(&self, update: ClientUpdate) {
        if self.updates.send(update).is_ok() {
            (self.waker)();
        }
    }
}

struct Connection<S> {
    socket: S,
    pending: HashMap<String, Pending>,
    next_id: u64,
    oversized: Vec<(String, usize)>,
}

impl<S> Connection<S>
where
    S: SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    fn new(socket: S) -> Self {
        Self {
            socket,
            pending: HashMap::new(),
            next_id: 1,
            oversized: Vec::new(),
        }
    }

    async fn call(&mut self, method: &str, params: Value, pending: Pending) -> Result<(), String> {
        let id = format!("ui-{}", self.next_id);
        self.next_id += 1;
        self.pending.insert(id.clone(), pending);
        let request = json!({"id": id, "method": method, "params": params}).to_string();
        if request.len() > MAX_REQUEST_BYTES {
            self.oversized.push((id, request.len()));
            return Ok(());
        }
        self.socket
            .send(Message::Text(request.into()))
            .await
            .map_err(|error| format!("websocket write failed: {error}"))
    }

    async fn refuse_oversized(&mut self, notifier: &Notifier) -> Result<(), String> {
        for (id, bytes) in std::mem::take(&mut self.oversized) {
            let message = format!(
                "This is {} MB, more than the {} MB Meridian can send at once. Use fewer or smaller attachments, or a shorter message.",
                bytes.div_ceil(1024 * 1024),
                MAX_REQUEST_BYTES / (1024 * 1024),
            );
            self.fail(id, message, notifier).await?;
        }
        Ok(())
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
        let method = format!("{method}-with-attachments");
        self.call(
            &method,
            encode(WithAttachments { input, attachments })?,
            pending,
        )
        .await
    }
}
