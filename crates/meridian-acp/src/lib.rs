//! Agent Client Protocol JSON-RPC transport.
//!
//! ACP v2 runs newline-delimited JSON-RPC over stdio. This crate implements
//! the transport without provider-specific policy: requests are correlated,
//! malformed input is isolated, EOF fails every pending request, and agent-to-
//! client requests are exposed so permission and MCP bridging policy can live
//! in the provider layer.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, mpsc, oneshot};

pub const PROTOCOL_VERSION: u64 = 2;
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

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
    },
    Malformed {
        error: String,
    },
    Closed {
        reason: String,
    },
}

#[derive(Debug)]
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
    },
}

struct SharedState {
    pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, JsonRpcError>>>>,
    next_id: AtomicU64,
    close_reason: Mutex<Option<String>>,
}

impl SharedState {
    fn close(&self, reason: String) -> bool {
        let mut close_reason = self.close_reason.lock().expect("ACP close mutex poisoned");
        if close_reason.is_some() {
            return false;
        }
        *close_reason = Some(reason.clone());
        let mut pending = self.pending.lock().expect("ACP pending mutex poisoned");
        for (_, reply) in pending.drain() {
            let _ = reply.send(Err(JsonRpcError {
                code: -32000,
                message: reason.clone(),
                data: None,
            }));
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
    events: broadcast::Sender<AcpClientEvent>,
    shared: Arc<SharedState>,
}

impl AcpClient {
    pub fn new<R, W>(reader: R, writer: W) -> Self
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let (outgoing, outgoing_rx) = mpsc::channel(256);
        let (events, _) = broadcast::channel(1024);
        let shared = Arc::new(SharedState {
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            close_reason: Mutex::new(None),
        });
        tokio::spawn(write_loop(
            writer,
            outgoing_rx,
            shared.clone(),
            events.clone(),
        ));
        tokio::spawn(read_loop(reader, shared.clone(), events.clone()));
        Self {
            outgoing,
            events,
            shared,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AcpClientEvent> {
        self.events.subscribe()
    }

    pub async fn request(&self, method: impl Into<String>, params: Value) -> AcpResult<Value> {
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
            .insert(key.clone(), reply);
        if self
            .outgoing
            .send(OutgoingMessage::Request {
                id,
                method: method.into(),
                params,
            })
            .await
            .is_err()
        {
            self.shared
                .pending
                .lock()
                .expect("ACP pending mutex poisoned")
                .remove(&key);
            return Err(AcpError::TransportClosed("writer stopped".to_owned()));
        }
        match rx.await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(AcpError::JsonRpc(error.code, error.message)),
            Err(_) => Err(AcpError::TransportClosed(
                "response channel closed".to_owned(),
            )),
        }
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
            })
            .await
            .map_err(|_| AcpError::TransportClosed("writer stopped".to_owned()))
    }

    pub async fn respond_error(&self, id: Value, error: JsonRpcError) -> AcpResult<()> {
        self.outgoing
            .send(OutgoingMessage::Response {
                id,
                result: Err(error),
            })
            .await
            .map_err(|_| AcpError::TransportClosed("writer stopped".to_owned()))
    }

    pub async fn initialize(&self, client_name: &str, client_version: &str) -> AcpResult<Value> {
        self.request(
            "initialize",
            serde_json::json!({
                "protocolVersion": PROTOCOL_VERSION,
                "info": { "name": client_name, "version": client_version },
                "capabilities": {
                    "prompt": { "embeddedContext": {}, "image": {}, "audio": {} },
                    "mcp": { "stdio": {}, "http": {}, "acp": {} },
                    "elicitation": {}
                }
            }),
        )
        .await
    }

    pub async fn session_new(
        &self,
        cwd: impl Into<String>,
        mcp_servers: Value,
    ) -> AcpResult<String> {
        let result = self
            .request(
                "session/new",
                serde_json::json!({ "cwd": cwd.into(), "mcpServers": mcp_servers }),
            )
            .await?;
        result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                AcpError::JsonRpc(-32603, "session/new response missing sessionId".to_owned())
            })
    }

    pub async fn prompt_text(&self, session_id: &str, text: &str) -> AcpResult<Value> {
        self.request(
            "session/prompt",
            serde_json::json!({
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": text }]
            }),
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
    events: broadcast::Sender<AcpClientEvent>,
) where
    W: AsyncWrite + Send + Unpin,
{
    while let Some(message) = outgoing.recv().await {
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
            } => {
                serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result })
            }
            OutgoingMessage::Response {
                id,
                result: Err(error),
            } => {
                serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": error })
            }
        };
        let mut line = match serde_json::to_vec(&value) {
            Ok(line) => line,
            Err(error) => {
                let _ = events.send(AcpClientEvent::Malformed {
                    error: error.to_string(),
                });
                continue;
            }
        };
        line.push(b'\n');
        if writer.write_all(&line).await.is_err() || writer.flush().await.is_err() {
            let reason = "writer closed".to_owned();
            if shared.close(reason.clone()) {
                let _ = events.send(AcpClientEvent::Closed { reason });
            }
            break;
        }
    }
}

async fn read_loop<R>(
    mut reader: R,
    shared: Arc<SharedState>,
    events: broadcast::Sender<AcpClientEvent>,
) where
    R: AsyncRead + Send + Unpin,
{
    let mut bytes = Vec::with_capacity(8192);
    let mut chunk = [0_u8; 8192];
    let close_reason = loop {
        match reader.read(&mut chunk).await {
            Ok(0) => {
                if !bytes.is_empty() {
                    process_line(&bytes, &shared, &events);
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
                    process_line(&line[..line.len() - 1], &shared, &events);
                }
            }
            Err(error) => break format!("read failed: {error}"),
        }
    };
    if shared.close(close_reason.clone()) {
        let _ = events.send(AcpClientEvent::Closed {
            reason: close_reason,
        });
    }
}

fn process_line(
    line: &[u8],
    shared: &Arc<SharedState>,
    events: &broadcast::Sender<AcpClientEvent>,
) {
    let line = match std::str::from_utf8(line) {
        Ok(line) => line.trim(),
        Err(error) => {
            let _ = events.send(AcpClientEvent::Malformed {
                error: format!("invalid utf-8: {error}"),
            });
            return;
        }
    };
    if line.is_empty() {
        return;
    }
    let value = match serde_json::from_str::<Value>(line) {
        Ok(value) => value,
        Err(error) => {
            let _ = events.send(AcpClientEvent::Malformed {
                error: error.to_string(),
            });
            return;
        }
    };

    if let Some(method) = value.get("method").and_then(Value::as_str) {
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        if let Some(id) = value.get("id").cloned() {
            let _ = events.send(AcpClientEvent::Request {
                id,
                method: method.to_owned(),
                params,
            });
        } else {
            let _ = events.send(AcpClientEvent::Notification {
                method: method.to_owned(),
                params,
            });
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
        if let Some(reply) = reply {
            if let Some(error) = value.get("error") {
                let error =
                    serde_json::from_value::<JsonRpcError>(error.clone()).unwrap_or(JsonRpcError {
                        code: -32000,
                        message: "unparseable JSON-RPC error".to_owned(),
                        data: Some(error.clone()),
                    });
                let _ = reply.send(Err(error));
            } else {
                let _ = reply.send(Ok(value.get("result").cloned().unwrap_or(Value::Null)));
            }
        }
    }
}

fn id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_else(|_| id.to_string())
}

pub struct AcpProcess {
    pub child: Child,
    pub client: AcpClient,
}

pub async fn spawn_process(
    program: impl AsRef<std::ffi::OsStr>,
    args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
    cwd: Option<PathBuf>,
) -> std::io::Result<AcpProcess> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("child stdout missing"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("child stdin missing"))?;
    Ok(AcpProcess {
        child,
        client: AcpClient::new(stdout, stdin),
    })
}
