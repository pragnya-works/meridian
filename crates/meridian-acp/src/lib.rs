//! Agent Client Protocol JSON-RPC transport.
//!
//! ACP runs newline-delimited JSON-RPC over stdio. This crate implements the
//! transport without provider-specific policy: requests are correlated,
//! malformed input is isolated, EOF fails every pending request, and agent-to-
//! client requests are exposed so permission and file-system policy can live
//! in the provider layer.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};

pub const PROTOCOL_VERSION: u64 = 1;
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const STDERR_TAIL_BYTES: usize = 16 * 1024;

/// Receiver for agent-initiated traffic. It is unbounded and has exactly one
/// consumer so agent requests are never dropped under load; a dropped
/// `session/request_permission` would leave the agent blocked forever.
pub struct AcpEvents(mpsc::UnboundedReceiver<Incoming>);
type EventSender = mpsc::UnboundedSender<Incoming>;

/// A reply and its position among the agent's messages.
type Response = (Result<Value, JsonRpcError>, u64);
type Reply = oneshot::Sender<Response>;

enum Incoming {
    Event(AcpClientEvent),
    OrderedResponse(Reply, Response),
}

impl Incoming {
    fn event(self) -> Option<AcpClientEvent> {
        match self {
            Self::Event(event) => Some(event),
            Self::OrderedResponse(reply, response) => {
                let _ = reply.send(response);
                None
            }
        }
    }
}

impl AcpEvents {
    pub async fn recv(&mut self) -> Option<AcpClientEvent> {
        loop {
            if let Some(event) = self.0.recv().await?.event() {
                return Some(event);
            }
        }
    }

    pub fn try_recv(&mut self) -> Result<AcpClientEvent, mpsc::error::TryRecvError> {
        loop {
            if let Some(event) = self.0.try_recv()?.event() {
                return Ok(event);
            }
        }
    }
}

fn send_event(events: &EventSender, event: AcpClientEvent) {
    let _ = events.send(Incoming::Event(event));
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsCapabilities {
    pub read_text_file: bool,
    pub write_text_file: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCapabilities {
    pub fs: FsCapabilities,
    pub terminal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elicitation: Option<ElicitationCapabilities>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElicitationCapabilities {
    pub form: FormCapability,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormCapability {}

#[derive(Clone, Debug, PartialEq)]
pub struct NewSession {
    pub session_id: String,
    /// Full `session/new` result, including optional modes, models, and
    /// config options advertised by the agent.
    pub result: Value,
    /// Position of the reply among the agent's messages. See [`Sequenced`].
    pub seq: u64,
}

/// A result and the position of its message in what the agent sent.
///
/// Every message read from the agent is numbered in arrival order, from one.
/// A reply and a notification can be handled on different tasks, so comparing
/// their numbers is how a consumer knows which one the agent sent last.
#[derive(Clone, Debug, PartialEq)]
pub struct Sequenced {
    pub value: Value,
    pub seq: u64,
    /// Position of the last message read before the request was sent. A
    /// message numbered between this and `seq` arrived while the agent was
    /// handling the request.
    pub sent_after: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    #[error("JSON-RPC error {0}: {1}")]
    JsonRpc(i64, String),
    #[error("transport closed: {0}")]
    TransportClosed(String),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("process exited with status {0}")]
    ProcessExited(std::process::ExitStatus),
}

pub type AcpResult<T> = Result<T, AcpError>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpClientEvent {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
        #[serde(skip, default = "Instant::now")]
        received_at: Instant,
        /// Position among the agent's messages. See [`Sequenced`].
        #[serde(skip, default)]
        seq: u64,
    },
    Malformed {
        error: String,
    },
    Closed {
        reason: String,
    },
}

enum OutgoingMessage {
    Request {
        id: u64,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: Value,
        result: Result<Value, JsonRpcError>,
        flushed: Option<oneshot::Sender<()>>,
    },
}

struct SharedState {
    pending: Mutex<HashMap<String, PendingReply>>,
    next_id: AtomicU64,
    /// Position of the last message read from the agent.
    read_seq: AtomicU64,
    close_reason: Mutex<Option<String>>,
}

struct PendingReply {
    reply: Reply,
    mode: ReplyMode,
}

#[derive(Clone, Copy)]
enum ReplyMode {
    Standard,
    Ordered,
    Raw { max_bytes: usize },
}

impl SharedState {
    fn close(&self, reason: String) -> bool {
        let mut close_reason = self.close_reason.lock().expect("ACP close mutex poisoned");
        if close_reason.is_some() {
            return false;
        }
        *close_reason = Some(reason.clone());
        let mut pending = self.pending.lock().expect("ACP pending mutex poisoned");
        for (_, PendingReply { reply, .. }) in pending.drain() {
            let _ = reply.send((
                Err(JsonRpcError {
                    code: -32000,
                    message: reason.clone(),
                    data: None,
                }),
                0,
            ));
        }
        true
    }

    fn close_reason(&self) -> Option<String> {
        self.close_reason
            .lock()
            .expect("ACP close mutex poisoned")
            .clone()
    }
}

/// Bidirectional ACP JSON-RPC client.
#[derive(Clone)]
pub struct AcpClient {
    outgoing: mpsc::Sender<OutgoingMessage>,
    shared: Arc<SharedState>,
}

pub struct PendingRequest {
    shared: Arc<SharedState>,
    key: String,
    reply: oneshot::Receiver<Response>,
    sent_after: u64,
}

impl PendingRequest {
    pub async fn response(self) -> AcpResult<Value> {
        Ok(self.sequenced_response().await?.value)
    }

    pub async fn sequenced_response(mut self) -> AcpResult<Sequenced> {
        match (&mut self.reply).await {
            Ok((Ok(value), seq)) => Ok(Sequenced {
                value,
                seq,
                sent_after: self.sent_after,
            }),
            Ok((Err(error), _)) => Err(AcpError::JsonRpc(error.code, error.message)),
            Err(_) => Err(AcpError::TransportClosed(
                "response channel closed".to_owned(),
            )),
        }
    }
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        self.shared
            .pending
            .lock()
            .expect("ACP pending mutex poisoned")
            .remove(&self.key);
    }
}

impl AcpClient {
    pub fn new<R, W>(reader: R, writer: W) -> (Self, AcpEvents)
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let (outgoing, outgoing_rx) = mpsc::channel(256);
        let (events, events_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(SharedState {
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            read_seq: AtomicU64::new(0),
            close_reason: Mutex::new(None),
        });
        tokio::spawn(write_loop(
            writer,
            outgoing_rx,
            shared.clone(),
            events.clone(),
        ));
        tokio::spawn(read_loop(reader, shared.clone(), events));
        (Self { outgoing, shared }, AcpEvents(events_rx))
    }

    pub fn close_reason(&self) -> Option<String> {
        self.shared.close_reason()
    }

    pub async fn request(&self, method: impl Into<String>, params: Value) -> AcpResult<Value> {
        self.start_request(method, params).await?.response().await
    }

    /// Reads the result JSON without converting decimal numbers to floats.
    pub async fn request_raw_json(
        &self,
        method: &str,
        params: Value,
        max_bytes: usize,
    ) -> AcpResult<String> {
        let result = self
            .enqueue_request(method.into(), params, ReplyMode::Raw { max_bytes })
            .await?
            .response()
            .await?;
        Ok(serde_json::from_value(result)?)
    }

    pub async fn sequenced_request(
        &self,
        method: impl Into<String>,
        params: Value,
    ) -> AcpResult<Sequenced> {
        self.start_request(method, params)
            .await?
            .sequenced_response()
            .await
    }

    /// Enqueues the request before returning its response future.
    pub async fn start_request(
        &self,
        method: impl Into<String>,
        params: Value,
    ) -> AcpResult<PendingRequest> {
        self.enqueue_request(method.into(), params, ReplyMode::Standard)
            .await
    }

    async fn enqueue_request(
        &self,
        method: String,
        params: Value,
        mode: ReplyMode,
    ) -> AcpResult<PendingRequest> {
        if let Some(reason) = self.shared.close_reason() {
            return Err(AcpError::TransportClosed(reason));
        }
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let key = id_key(&Value::from(id));
        let (reply, rx) = oneshot::channel();
        self.shared
            .pending
            .lock()
            .expect("ACP pending mutex poisoned")
            .insert(key.clone(), PendingReply { reply, mode });
        let pending = PendingRequest {
            shared: self.shared.clone(),
            key,
            reply: rx,
            sent_after: self.shared.read_seq.load(Ordering::SeqCst),
        };
        if self
            .outgoing
            .send(OutgoingMessage::Request { id, method, params })
            .await
            .is_err()
        {
            return Err(AcpError::TransportClosed("writer stopped".to_owned()));
        }
        Ok(pending)
    }

    pub async fn notify(&self, method: impl Into<String>, params: Value) -> AcpResult<()> {
        self.outgoing
            .send(OutgoingMessage::Notification {
                method: method.into(),
                params,
            })
            .await
            .map_err(|_| AcpError::TransportClosed("writer stopped".to_owned()))
    }

    pub async fn respond(&self, id: Value, result: Value) -> AcpResult<()> {
        self.outgoing
            .send(OutgoingMessage::Response {
                id,
                result: Ok(result),
                flushed: None,
            })
            .await
            .map_err(|_| AcpError::TransportClosed("writer stopped".to_owned()))
    }

    /// Unlike `respond`, wait until the response has been written to stdio.
    pub async fn respond_flushed(&self, id: Value, result: Value) -> AcpResult<()> {
        let (flushed, wait) = oneshot::channel();
        self.outgoing
            .send(OutgoingMessage::Response {
                id,
                result: Ok(result),
                flushed: Some(flushed),
            })
            .await
            .map_err(|_| AcpError::TransportClosed("writer stopped".to_owned()))?;
        wait.await
            .map_err(|_| AcpError::TransportClosed("response was not flushed".to_owned()))
    }

    pub async fn respond_error(&self, id: Value, error: JsonRpcError) -> AcpResult<()> {
        self.outgoing
            .send(OutgoingMessage::Response {
                id,
                result: Err(error),
                flushed: None,
            })
            .await
            .map_err(|_| AcpError::TransportClosed("writer stopped".to_owned()))
    }

    /// Negotiates the protocol version and returns the agent's full
    /// `initialize` result (capabilities, auth methods, agent info).
    pub async fn initialize(
        &self,
        client_name: &str,
        client_version: &str,
        capabilities: &ClientCapabilities,
    ) -> AcpResult<Value> {
        let result = self
            .request(
                "initialize",
                serde_json::json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "clientCapabilities": capabilities,
                    "clientInfo": { "name": client_name, "version": client_version }
                }),
            )
            .await?;
        match result.get("protocolVersion").and_then(Value::as_u64) {
            Some(PROTOCOL_VERSION) => Ok(result),
            Some(other) => Err(AcpError::JsonRpc(
                -32603,
                format!("agent selected unsupported ACP protocol version {other}"),
            )),
            None => Err(AcpError::JsonRpc(
                -32603,
                "initialize response missing protocolVersion".to_owned(),
            )),
        }
    }

    pub async fn authenticate(&self, method_id: &str) -> AcpResult<Value> {
        self.request("authenticate", serde_json::json!({ "methodId": method_id }))
            .await
    }

    pub async fn session_new(
        &self,
        cwd: impl Into<String>,
        mcp_servers: Value,
    ) -> AcpResult<NewSession> {
        let Sequenced {
            value: result, seq, ..
        } = self
            .sequenced_request(
                "session/new",
                serde_json::json!({ "cwd": cwd.into(), "mcpServers": mcp_servers }),
            )
            .await?;
        let session_id = result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                AcpError::JsonRpc(-32603, "session/new response missing sessionId".to_owned())
            })?;
        Ok(NewSession {
            session_id,
            result,
            seq,
        })
    }

    /// Loads a saved session. The agent replays its history as updates before
    /// it replies, so the reply is ready only once the event consumer has
    /// taken those updates. The consumer must keep reading during the load.
    pub async fn session_load(
        &self,
        session_id: &str,
        cwd: impl Into<String>,
        mcp_servers: Value,
    ) -> AcpResult<Sequenced> {
        self.enqueue_request(
            "session/load".into(),
            serde_json::json!({
                "sessionId": session_id,
                "cwd": cwd.into(),
                "mcpServers": mcp_servers
            }),
            ReplyMode::Ordered,
        )
        .await?
        .sequenced_response()
        .await
    }

    /// Sends a prompt and resolves with the turn result (`stopReason`) once
    /// the agent finishes. Updates for the turn arrive on [`AcpEvents`] while
    /// this future is pending.
    pub async fn prompt(&self, session_id: &str, prompt: Value) -> AcpResult<Value> {
        self.start_prompt(session_id, prompt)
            .await?
            .response()
            .await
    }

    pub async fn start_prompt(&self, session_id: &str, prompt: Value) -> AcpResult<PendingRequest> {
        self.enqueue_prompt(session_id, prompt, false).await
    }

    /// The response becomes ready once the event consumer has taken all
    /// preceding agent updates. The consumer must keep reading during the prompt.
    pub async fn start_ordered_prompt(
        &self,
        session_id: &str,
        prompt: Value,
    ) -> AcpResult<PendingRequest> {
        self.enqueue_prompt(session_id, prompt, true).await
    }

    async fn enqueue_prompt(
        &self,
        session_id: &str,
        prompt: Value,
        ordered: bool,
    ) -> AcpResult<PendingRequest> {
        self.enqueue_request(
            "session/prompt".into(),
            serde_json::json!({ "sessionId": session_id, "prompt": prompt }),
            if ordered {
                ReplyMode::Ordered
            } else {
                ReplyMode::Standard
            },
        )
        .await
    }

    pub async fn prompt_text(&self, session_id: &str, text: &str) -> AcpResult<Value> {
        self.prompt(
            session_id,
            serde_json::json!([{ "type": "text", "text": text }]),
        )
        .await
    }

    pub async fn set_mode(&self, session_id: &str, mode_id: &str) -> AcpResult<Sequenced> {
        self.sequenced_request(
            "session/set_mode",
            serde_json::json!({ "sessionId": session_id, "modeId": mode_id }),
        )
        .await
    }

    pub async fn set_model(&self, session_id: &str, model_id: &str) -> AcpResult<Sequenced> {
        self.sequenced_request(
            "session/set_model",
            serde_json::json!({ "sessionId": session_id, "modelId": model_id }),
        )
        .await
    }

    pub async fn set_config_option(
        &self,
        session_id: &str,
        config_id: &str,
        value: Value,
    ) -> AcpResult<Sequenced> {
        self.sequenced_request(
            "session/set_config_option",
            serde_json::json!({ "sessionId": session_id, "configId": config_id, "value": value }),
        )
        .await
    }

    pub async fn cancel(&self, session_id: &str) -> AcpResult<()> {
        self.notify(
            "session/cancel",
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
    }
}

async fn write_loop<W>(
    mut writer: W,
    mut outgoing: mpsc::Receiver<OutgoingMessage>,
    shared: Arc<SharedState>,
    events: EventSender,
) where
    W: AsyncWrite + Send + Unpin,
{
    while let Some(message) = outgoing.recv().await {
        let mut complete = None;
        let value = match message {
            OutgoingMessage::Request { id, method, params } => {
                serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
            }
            OutgoingMessage::Notification { method, params } => {
                serde_json::json!({ "jsonrpc": "2.0", "method": method, "params": params })
            }
            OutgoingMessage::Response {
                id,
                result: Ok(result),
                flushed,
            } => {
                if flushed.as_ref().is_some_and(oneshot::Sender::is_closed) {
                    continue;
                }
                complete = flushed;
                serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result })
            }
            OutgoingMessage::Response {
                id,
                result: Err(error),
                ..
            } => {
                serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": error })
            }
        };
        let mut line = match serde_json::to_vec(&value) {
            Ok(line) => line,
            Err(error) => {
                send_event(
                    &events,
                    AcpClientEvent::Malformed {
                        error: error.to_string(),
                    },
                );
                continue;
            }
        };
        line.push(b'\n');
        if writer.write_all(&line).await.is_err() || writer.flush().await.is_err() {
            let reason = "writer closed".to_owned();
            if shared.close(reason.clone()) {
                send_event(&events, AcpClientEvent::Closed { reason });
            }
            break;
        }
        if let Some(complete) = complete {
            let _ = complete.send(());
        }
    }
}

async fn read_loop<R>(mut reader: R, shared: Arc<SharedState>, events: EventSender)
where
    R: AsyncRead + Send + Unpin,
{
    let mut bytes = Vec::with_capacity(8192);
    let mut chunk = [0_u8; 8192];
    let mut seq = 0_u64;
    let close_reason = loop {
        match reader.read(&mut chunk).await {
            Ok(0) => {
                if !bytes.is_empty() {
                    seq += 1;
                    process_line(&bytes, seq, &shared, &events);
                }
                break "input stream ended".to_owned();
            }
            Ok(count) => {
                bytes.extend_from_slice(&chunk[..count]);
                if bytes.len() > MAX_MESSAGE_BYTES {
                    break format!("message exceeded {MAX_MESSAGE_BYTES} bytes");
                }
                while let Some(position) = bytes.iter().position(|byte| *byte == b'\n') {
                    let line = bytes.drain(..=position).collect::<Vec<_>>();
                    seq += 1;
                    process_line(&line[..line.len() - 1], seq, &shared, &events);
                }
            }
            Err(error) => break format!("read failed: {error}"),
        }
    };
    if shared.close(close_reason.clone()) {
        send_event(
            &events,
            AcpClientEvent::Closed {
                reason: close_reason,
            },
        );
    }
}

fn process_line(line: &[u8], seq: u64, shared: &Arc<SharedState>, events: &EventSender) {
    shared.read_seq.store(seq, Ordering::SeqCst);
    let line = match std::str::from_utf8(line) {
        Ok(line) => line.trim(),
        Err(error) => {
            send_event(
                events,
                AcpClientEvent::Malformed {
                    error: format!("invalid utf-8: {error}"),
                },
            );
            return;
        }
    };
    if line.is_empty() {
        return;
    }
    let value = match serde_json::from_str::<Value>(line) {
        Ok(value) => value,
        Err(error) => {
            send_event(
                events,
                AcpClientEvent::Malformed {
                    error: error.to_string(),
                },
            );
            return;
        }
    };

    if let Some(method) = value.get("method").and_then(Value::as_str) {
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        if let Some(id) = value.get("id").cloned() {
            send_event(
                events,
                AcpClientEvent::Request {
                    id,
                    method: method.to_owned(),
                    params,
                },
            );
        } else {
            send_event(
                events,
                AcpClientEvent::Notification {
                    method: method.to_owned(),
                    params,
                    received_at: Instant::now(),
                    seq,
                },
            );
        }
        return;
    }

    if let Some(id) = value.get("id") {
        let key = id_key(id);
        let reply = shared
            .pending
            .lock()
            .expect("ACP pending mutex poisoned")
            .remove(&key);
        if let Some(PendingReply { reply, mode }) = reply {
            let response = if let Some(error) = value.get("error") {
                let error =
                    serde_json::from_value::<JsonRpcError>(error.clone()).unwrap_or(JsonRpcError {
                        code: -32000,
                        message: "unparseable JSON-RPC error".to_owned(),
                        data: Some(error.clone()),
                    });
                Err(error)
            } else if let ReplyMode::Raw { max_bytes } = mode {
                raw_result(line, max_bytes)
            } else {
                Ok(value.get("result").cloned().unwrap_or(Value::Null))
            };
            if matches!(mode, ReplyMode::Ordered) {
                let _ = events.send(Incoming::OrderedResponse(reply, (response, seq)));
            } else {
                let _ = reply.send((response, seq));
            }
        }
    }
}

fn raw_result(line: &str, max_bytes: usize) -> Result<Value, JsonRpcError> {
    #[derive(Deserialize)]
    struct Envelope<'a> {
        #[serde(borrow)]
        result: &'a serde_json::value::RawValue,
    }

    let result = serde_json::from_str::<Envelope<'_>>(line)
        .ok()
        .map(|envelope| envelope.result.get())
        .filter(|result| result.len() <= max_bytes)
        .ok_or_else(|| JsonRpcError {
            code: -32603,
            message: "Missing, invalid or oversized JSON-RPC result".to_owned(),
            data: None,
        })?;
    Ok(Value::String(result.to_owned()))
}

fn id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_else(|_| id.to_string())
}

/// Bounded tail of an agent's stderr, kept for diagnostics when a session
/// fails. Older bytes are discarded so a noisy agent cannot grow memory.
#[derive(Clone, Debug, Default)]
pub struct StderrTail {
    bytes: Arc<Mutex<VecDeque<u8>>>,
}

impl StderrTail {
    fn spawn_reader<R>(mut reader: R) -> Self
    where
        R: AsyncRead + Send + Unpin + 'static,
    {
        let tail = Self::default();
        let sink = tail.clone();
        tokio::spawn(async move {
            let mut chunk = [0_u8; 4096];
            while let Ok(count) = reader.read(&mut chunk).await {
                if count == 0 {
                    break;
                }
                sink.push(&chunk[..count]);
            }
        });
        tail
    }

    fn push(&self, chunk: &[u8]) {
        let mut bytes = self.bytes.lock().expect("stderr tail mutex poisoned");
        bytes.extend(chunk);
        let overflow = bytes.len().saturating_sub(STDERR_TAIL_BYTES);
        bytes.drain(..overflow);
    }

    pub fn snapshot(&self) -> String {
        let bytes = self.bytes.lock().expect("stderr tail mutex poisoned");
        let (front, back) = bytes.as_slices();
        let mut joined = Vec::with_capacity(bytes.len());
        joined.extend_from_slice(front);
        joined.extend_from_slice(back);
        String::from_utf8_lossy(&joined).trim().to_owned()
    }
}

pub struct AcpProcess {
    pub child: Child,
    pub client: AcpClient,
    pub events: AcpEvents,
    pub stderr: StderrTail,
}

pub fn spawn_process(
    program: impl AsRef<std::ffi::OsStr>,
    args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
    cwd: Option<PathBuf>,
    env: &[(String, String)],
) -> std::io::Result<AcpProcess> {
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(env.iter().map(|(key, value)| (key, value)))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command.spawn()?;
    let stderr = child
        .stderr
        .take()
        .map(StderrTail::spawn_reader)
        .unwrap_or_default();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("child stdout missing"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("child stdin missing"))?;
    let (client, events) = AcpClient::new(stdout, stdin);
    Ok(AcpProcess {
        child,
        client,
        events,
        stderr,
    })
}
