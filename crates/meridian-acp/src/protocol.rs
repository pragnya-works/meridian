use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Instant;
use tokio::sync::oneshot;

pub const PROTOCOL_VERSION: u64 = 1;
pub(super) const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagents: Option<SubagentCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionCapabilities>,
    #[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentCapabilities {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCapabilities {
    pub cursors: CursorCapabilities,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorCapabilities {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElicitationCapabilities {
    pub form: FormCapability,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormCapability {}

#[derive(Clone, Debug, PartialEq)]
pub struct NewSession {
    pub session_id: String,
    pub result: Value,
    pub seq: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sequenced {
    pub value: Value,
    pub seq: u64,
    pub sent_after: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

const MAX_DETAIL_CHARS: usize = 2000;

impl JsonRpcError {
    pub(super) fn into_description(self) -> String {
        let detail = self
            .data
            .as_ref()
            .and_then(|data| data.as_str().or_else(|| data.get("message")?.as_str()))
            .map(str::trim)
            .filter(|detail| !detail.is_empty() && !self.message.contains(detail));
        match detail {
            Some(detail) => {
                let detail: String = detail.chars().take(MAX_DETAIL_CHARS).collect();
                format!("{}: {detail}", self.message)
            }
            None => self.message,
        }
    }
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

pub(super) enum OutgoingMessage {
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
