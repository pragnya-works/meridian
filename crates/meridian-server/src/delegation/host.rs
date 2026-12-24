//! Meridian's end of the tool server: a port on this machine that the relays
//! connect to, speaking MCP once they have said who they are.

use super::{Delegation, SERVER_NAME, Shared, calls};
use meridian_core::ids::ThreadId;
use serde_json::{Value, json};
use std::sync::Weak;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::OwnedReadHalf;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::{Duration, timeout};

const PROTOCOL_VERSION: &str = "2025-06-18";
/// A call carries at most one task, so nothing longer is one.
const REQUEST_BYTES: usize = 256 * 1024;
const TOKEN_BYTES: usize = 256;
/// A relay says who it is as soon as it connects.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) async fn accept(
    listener: TcpListener,
    shared: Weak<Shared>,
    mut shutdown: watch::Receiver<()>,
) {
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    tokio::spawn(serve(stream, shared.clone()));
                }
                Err(error) => {
                    tracing::warn!(%error, "could not accept a sub-agent tool connection");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
            // The sender only goes, it never sends.
            _ = shutdown.changed() => return,
        }
    }
}

/// The next line of at most `limit` bytes, or `None` once there is no more
/// of the conversation to trust.
async fn line(reader: &mut BufReader<OwnedReadHalf>, limit: usize) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let mut bounded = reader.take(limit as u64 + 1);
    bounded.read_until(b'\n', &mut line).await.ok()?;
    if line.pop() != Some(b'\n') {
        return None;
    }
    Some(line)
}

async fn serve(stream: TcpStream, shared: Weak<Shared>) {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let Ok(Some(token)) = timeout(HELLO_TIMEOUT, line(&mut reader, TOKEN_BYTES)).await else {
        return;
    };
    let token = String::from_utf8_lossy(&token).into_owned();
    let Some(thread_id) = shared
        .upgrade()
        .and_then(|shared| Delegation(shared).holder(&token))
    else {
        tracing::warn!("refused a sub-agent tool connection with an unknown token");
        return;
    };
    while let Some(request) = line(&mut reader, REQUEST_BYTES).await {
        if request.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let Some(response) = answer(&Delegation(shared), &thread_id, &request).await else {
            continue;
        };
        let mut response = response.to_string();
        response.push('\n');
        if write.write_all(response.as_bytes()).await.is_err() {
            return;
        }
    }
}

/// The response to one message, or `None` for a notification.
async fn answer(delegation: &Delegation, thread_id: &ThreadId, request: &[u8]) -> Option<Value> {
    let Ok(request) = serde_json::from_slice::<Value>(request) else {
        return Some(error(Value::Null, -32700, "Parse error"));
    };
    let id = request.get("id").filter(|id| !id.is_null())?.clone();
    let params = &request["params"];
    let result = match request["method"].as_str()? {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or(PROTOCOL_VERSION),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": calls::tools(&delegation.agents()) }),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let called = calls::call(delegation, thread_id, name, &params["arguments"]).await;
            let failed = called.is_err();
            let text = called.unwrap_or_else(|reason| reason);
            json!({ "content": [{"type": "text", "text": text}], "isError": failed })
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
