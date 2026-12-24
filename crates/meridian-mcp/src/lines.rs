//! Newline-delimited JSON-RPC, as MCP sends it over stdio.

use crate::McpError;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

const MAX_MESSAGE_BYTES: u64 = 16 * 1024 * 1024;

/// Reads messages, one a line. Blank lines are skipped.
pub(crate) struct Lines<R>(BufReader<R>);

impl<R: AsyncRead + Unpin> Lines<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self(BufReader::new(reader))
    }

    /// The reader, with what it read ahead.
    #[cfg(unix)]
    pub(crate) fn into_inner(self) -> BufReader<R> {
        self.0
    }

    /// The next message, or `None` when there are no more. A message over the
    /// limit ends the input, because nothing after it can be trusted to start
    /// at a boundary.
    pub(crate) async fn next(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            let mut line = Vec::new();
            let read = (&mut self.0)
                .take(MAX_MESSAGE_BYTES + 1)
                .read_until(b'\n', &mut line)
                .await?;
            if read == 0 || read as u64 > MAX_MESSAGE_BYTES {
                return Ok(None);
            }
            if !line.trim_ascii().is_empty() {
                return Ok(Some(line));
            }
        }
    }
}

pub(crate) async fn write_line<W>(writer: &mut W, message: &Value) -> Result<(), McpError>
where
    W: AsyncWrite + Unpin,
{
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await?;
    Ok(())
}

/// The id to answer `message` with. Notifications and replies have none.
pub(crate) fn request_id(message: &Value) -> Option<Value> {
    message.get("method")?;
    message.get("id").cloned()
}

pub(crate) fn failure(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

pub(crate) fn not_json() -> Value {
    failure(Value::Null, -32700, "parse error")
}
