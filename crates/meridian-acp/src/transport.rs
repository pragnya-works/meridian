use super::client::{AcpClient, PendingReply, SharedState};
use super::protocol::{AcpClientEvent, JsonRpcError, MAX_MESSAGE_BYTES, OutgoingMessage};
use super::{Incoming, send_event};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};

const STDERR_TAIL_BYTES: usize = 16 * 1024;

pub struct AcpEvents(pub(super) mpsc::UnboundedReceiver<Incoming>);
pub(super) type EventSender = mpsc::UnboundedSender<Incoming>;

pub(super) async fn write_loop<W>(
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

pub(super) async fn read_loop<R>(mut reader: R, shared: Arc<SharedState>, events: EventSender)
where
    R: AsyncRead + Send + Unpin,
{
    let mut bytes = Vec::with_capacity(8192);
    let mut chunk = [0_u8; 8192];
    let mut seq = 0_u64;
    let mut scanned = 0;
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
                while let Some(position) = bytes[scanned..].iter().position(|byte| *byte == b'\n') {
                    let line = bytes.drain(..=scanned + position).collect::<Vec<_>>();
                    scanned = 0;
                    seq += 1;
                    process_line(&line[..line.len() - 1], seq, &shared, &events);
                }
                scanned = bytes.len();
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
        if let Some(PendingReply { reply, ordered }) = reply {
            let response = if let Some(error) = value.get("error") {
                let error =
                    serde_json::from_value::<JsonRpcError>(error.clone()).unwrap_or(JsonRpcError {
                        code: -32000,
                        message: "unparseable JSON-RPC error".to_owned(),
                        data: Some(error.clone()),
                    });
                Err(error)
            } else {
                Ok(value.get("result").cloned().unwrap_or(Value::Null))
            };
            if ordered {
                let _ = events.send(Incoming::OrderedResponse(reply, (response, seq)));
            } else {
                let _ = reply.send((response, seq));
            }
        }
    }
}

pub(super) fn id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_else(|_| id.to_string())
}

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
    command.kill_on_drop(true);
    spawn_command(command, args, cwd, env)
}

pub fn spawn_agent_process(
    program: impl AsRef<std::ffi::OsStr>,
    args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
    cwd: Option<PathBuf>,
    env: &[(String, String)],
) -> std::io::Result<AcpProcess> {
    spawn_command(Command::new(program), args, cwd, env)
}

fn spawn_command(
    mut command: Command,
    args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
    cwd: Option<PathBuf>,
    env: &[(String, String)],
) -> std::io::Result<AcpProcess> {
    command
        .args(args)
        .envs(env.iter().map(|(key, value)| (key, value)))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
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
