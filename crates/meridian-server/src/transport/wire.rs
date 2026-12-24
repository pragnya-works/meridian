use crate::error::RuntimeError;
use meridian_store::StoredEvent;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRequest {
    pub id: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEnvelope {
    Response {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<WireError>,
    },
    Events {
        events: Vec<StoredEvent>,
    },
    ResyncRequired,
    ProviderChanged {
        provider_instance_id: String,
    },
    Terminal {
        event: crate::terminal::TerminalEvent,
    },
    TerminalSyncRequired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireError {
    pub code: i64,
    pub message: String,
}

impl WireError {
    pub(super) fn invalid_params(error: serde_json::Error) -> Self {
        Self {
            code: -32602,
            message: format!("invalid params: {error}"),
        }
    }

    pub(super) fn method_not_found(method: &str) -> Self {
        Self {
            code: -32601,
            message: format!("method not found: {method}"),
        }
    }

    pub(super) fn internal(error: RuntimeError) -> Self {
        Self {
            code: -32603,
            message: match error {
                RuntimeError::Provider(meridian_provider::ProviderError::Workspace(message)) => {
                    message
                }
                other => other.to_string(),
            },
        }
    }
}
