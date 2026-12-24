mod definitions;
mod lines;
#[cfg(unix)]
pub mod sharing;
mod tools;

use definitions::tool_definitions;
use lines::{Lines, failure, not_json, request_id, write_line};
use meridian_core::domain::RuntimeMode;
use meridian_core::ids::{RunId, ThreadId};
use meridian_server::Runtime;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

pub struct McpServer {
    runtime: Runtime,
    max_access: RuntimeMode,
}

impl McpServer {
    pub fn new(runtime: Runtime, max_access: RuntimeMode) -> Self {
        Self {
            runtime,
            max_access,
        }
    }

    fn check_access(&self, mode: &RuntimeMode) -> Result<(), String> {
        if mode.exceeds(Some(&self.max_access)) {
            return Err(format!(
                "{} access is above this connection's limit of {}. The user sets the limit with `meridian mcp --max-access`.",
                access_name(mode),
                access_name(&self.max_access),
            ));
        }
        Ok(())
    }

    async fn check_thread(&self, thread_id: &ThreadId) -> Result<(), String> {
        let state = self
            .runtime
            .load_thread(thread_id.clone())
            .await
            .map_err(|error| error.to_string())?;
        state
            .thread
            .map_or(Ok(()), |thread| self.check_access(&thread.runtime_mode))
    }

    async fn run_state(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
    ) -> Result<(bool, bool), String> {
        let state = self
            .runtime
            .load_thread(thread_id.clone())
            .await
            .map_err(|error| error.to_string())?;
        let ended = state
            .runs
            .iter()
            .any(|run| run.id == *run_id && run.status.is_terminal());
        let asks = state.runtime_requests.iter().any(|request| {
            request.run_id.as_ref() == Some(run_id) && request.resolved_at.is_none()
        });
        Ok((ended, asks))
    }

    pub async fn serve<R, W>(&self, reader: R, mut writer: W) -> Result<(), McpError>
    where
        R: AsyncRead + Send + Unpin,
        W: AsyncWrite + Send + Unpin,
    {
        let mut lines = Lines::new(reader);
        while let Some(line) = lines.next().await? {
            self.process_line(&line, &mut writer).await?;
        }
        Ok(())
    }

    async fn process_line<W>(&self, line: &[u8], writer: &mut W) -> Result<(), McpError>
    where
        W: AsyncWrite + Send + Unpin,
    {
        let message: Value = match serde_json::from_slice(line) {
            Ok(message) => message,
            Err(_) => return write_line(writer, &not_json()).await,
        };
        let Some(id) = request_id(&message) else {
            return Ok(());
        };
        let method = message["method"].as_str().unwrap_or_default();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let response = match method {
            "initialize" => success(
                id,
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "meridian", "version": env!("CARGO_PKG_VERSION") }
                }),
            ),
            "ping" => success(id, json!({})),
            "tools/list" => success(id, json!({ "tools": tool_definitions(&self.max_access) })),
            "tools/call" => self.call_tool(id, params).await,
            _ => failure(id, -32601, &format!("method not found: {method}")),
        };
        write_line(writer, &response).await
    }
}

fn success(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn required_string(arguments: &Value, key: &str) -> Result<String, String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("missing required string argument `{key}`"))
}

fn optional_string(arguments: &Value, key: &str) -> Option<String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

pub fn access_name(mode: &RuntimeMode) -> String {
    let name = serde_json::to_value(mode).unwrap_or_default();
    name.as_str().unwrap_or_default().to_owned()
}
