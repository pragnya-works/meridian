use crate::ids::{MessageId, NodeId, RunId, ThreadId, TurnItemId};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
    Developer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MessageStatus {
    Streaming,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub media_type: String,
    pub size: usize,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    pub role: MessageRole,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    pub status: MessageStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunStatus {
    Queued,
    Steering,
    Preparing,
    Starting,
    Running,
    Waiting,
    Interrupting,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl RunStatus {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::Steering
                | Self::Preparing
                | Self::Starting
                | Self::Running
                | Self::Waiting
                | Self::Interrupting
        )
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: RunId,
    pub thread_id: ThreadId,
    pub ordinal: u32,
    pub status: RunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_message_id: Option<MessageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_node_id: Option<NodeId>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TurnItemKind {
    UserMessage,
    AssistantMessage,
    Reasoning,
    ToolCall,
    CommandOutput,
    Plan,
    ProposedPlan,
    UserInputRequest,
    PermissionRequest,
    Error,
    Notification,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TurnItemStatus {
    Pending,
    Streaming,
    Completed,
    Failed,
    Cancelled,
}

impl TurnItemStatus {
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Pending | Self::Streaming)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantStreamTiming {
    pub first_chunk_bytes: usize,
    pub streamed_bytes: usize,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TurnItem {
    pub id: TurnItemId,
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_item_id: Option<TurnItemId>,
    pub ordinal: u32,
    pub kind: TurnItemKind,
    pub status: TurnItemStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Run {
    pub const INHERITED: &str = "inherited";
    pub const STEERED_INTO: &str = "steered_into";
    pub(crate) const SESSION_POSITION: &str = "session_position";
    pub(crate) const AFTER_REWIND: &str = "after_rewind";
    pub const REWOUND: &str = "rewound";

    pub fn is_inherited(&self) -> bool {
        self.metadata.contains_key(Self::INHERITED)
    }

    pub fn steered_into(&self) -> Option<&str> {
        self.metadata.get(Self::STEERED_INTO)?.as_str()
    }

    pub fn rewound_by(&self) -> Option<&str> {
        self.metadata.get(Self::REWOUND)?.as_str()
    }
}

const REPEATED_OUTPUT_BYTES: usize = 1024;

fn shed(value: &mut Value, text: &str) {
    let repeats = |copy: &str| copy.len() >= REPEATED_OUTPUT_BYTES && text.contains(copy);
    if value.as_str().is_some_and(repeats) {
        *value = Value::Null;
    }
}

const STOP_REQUESTED: &str = "stopRequested";
const STOPPABLE: &str = "stoppable";
const MESSAGEABLE: &str = "messageable";

impl TurnItem {
    pub fn assistant_stream_timing(&self) -> Option<AssistantStreamTiming> {
        AssistantStreamTiming::deserialize(self.payload.as_ref()?.get("stream_timing")?).ok()
    }

    pub fn launches_agent(&self) -> bool {
        let payload = self.payload.as_ref();
        payload.is_some_and(|payload| payload["launchesAgent"] == true)
    }

    pub fn stoppable(&self) -> bool {
        let payload = self.payload.as_ref();
        payload.is_some_and(|payload| payload[STOPPABLE] == true)
    }

    pub fn messageable(&self) -> bool {
        let payload = self.payload.as_ref();
        payload.is_some_and(|payload| payload[MESSAGEABLE] == true)
    }

    pub fn is_queued(&self) -> bool {
        self.status == TurnItemStatus::Pending && self.launches_agent() && self.messageable()
    }

    pub fn stop_requested(&self) -> bool {
        let payload = self.payload.as_ref();
        payload.is_some_and(|payload| payload[STOP_REQUESTED] == true)
    }

    pub(crate) fn release_sub_agent(&mut self) {
        if let Some(Value::Object(fields)) = &mut self.payload {
            fields.remove(STOP_REQUESTED);
            fields.remove(STOPPABLE);
            fields.remove(MESSAGEABLE);
        }
    }

    pub(crate) fn set_stop_requested(&mut self, requested: bool) {
        if requested {
            let payload = self
                .payload
                .get_or_insert_with(|| Value::Object(Default::default()));
            if let Some(fields) = payload.as_object_mut() {
                fields.insert(STOP_REQUESTED.to_owned(), Value::Bool(true));
            }
        } else if let Some(Value::Object(fields)) = &mut self.payload {
            fields.remove(STOP_REQUESTED);
        }
    }

    pub fn shed_repeated_output(&mut self) {
        if self.kind != TurnItemKind::ToolCall || self.status.is_open() {
            return;
        }
        let (Some(text), Some(Value::Object(payload))) = (&self.text, &mut self.payload) else {
            return;
        };
        match payload.get_mut("rawOutput") {
            Some(Value::Object(fields)) => {
                for key in ["message", "output"] {
                    if let Some(value) = fields.get_mut(key) {
                        shed(value, text);
                    }
                }
            }
            Some(raw) => shed(raw, text),
            None => {}
        }
        let blocks = payload.get_mut("content").and_then(Value::as_array_mut);
        let mut remaining = text.as_str();
        for block in blocks.into_iter().flatten() {
            if block["type"] == "content"
                && block["content"]["type"] == "text"
                && let Some(repeated) = block.pointer_mut("/content/text")
            {
                let Some(copy) = repeated.as_str() else { break };
                if copy.len() < REPEATED_OUTPUT_BYTES {
                    continue;
                }
                let Some((_, rest)) = remaining.split_once(copy) else {
                    break;
                };
                remaining = rest;
                *repeated = Value::Null;
            }
        }
    }

    pub fn is_sub_agent_message(&self) -> bool {
        self.kind == TurnItemKind::UserMessage && self.parent_item_id.is_some()
    }
}
