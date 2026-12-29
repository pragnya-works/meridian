use meridian_core::domain::{
    AssistantStreamTiming, ContextUsage, ProviderRequestKind, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_core::user_input::InputStatus;
use serde::{Deserialize, Serialize};
use std::fmt::Debug;
use std::time::Instant;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProviderEvent {
    TurnStarted {
        thread_id: ThreadId,
        run_id: RunId,
    },
    SessionBound {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        before: Option<String>,
        thread_id: ThreadId,
        run_id: RunId,
        session_id: String,
    },
    AssistantDelta {
        thread_id: ThreadId,
        run_id: RunId,
        message_id: MessageId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_timing: Option<AssistantStreamTiming>,
    },
    TurnItemUpdate {
        thread_id: ThreadId,
        run_id: RunId,
        item_id: TurnItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_item_id: Option<TurnItemId>,
        kind: TurnItemKind,
        status: TurnItemStatus,
        title: Option<String>,
        text: Option<String>,
        payload: Option<serde_json::Value>,
        #[serde(default)]
        append_text: bool,
    },
    PermissionRequested {
        thread_id: ThreadId,
        run_id: RunId,
        request_id: RuntimeRequestId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_item_id: Option<TurnItemId>,
        kind: ProviderRequestKind,
        prompt: String,
        payload: Option<serde_json::Value>,
    },
    PermissionWithdrawn {
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
    },
    UserInputClosed {
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        status: InputStatus,
    },
    ContextUsage {
        thread_id: ThreadId,
        run_id: RunId,
        usage: ContextUsage,
    },
    TurnFinished {
        thread_id: ThreadId,
        run_id: RunId,
        status: TerminalRunStatus,
        error: Option<String>,
    },
}

impl ProviderEvent {
    pub(super) fn launched_by(mut self, parent: Option<TurnItemId>) -> Self {
        if let Self::TurnItemUpdate { parent_item_id, .. } = &mut self {
            *parent_item_id = parent;
        }
        self
    }
}

#[derive(Default)]
pub(super) struct AssistantStream {
    pub(super) first: Option<(Instant, usize)>,
    pub(super) bytes: usize,
}

impl AssistantStream {
    pub(super) fn record(
        &mut self,
        received_at: Instant,
        chunk_bytes: usize,
    ) -> AssistantStreamTiming {
        let (first_at, first_chunk_bytes) = *self.first.get_or_insert((received_at, chunk_bytes));
        self.bytes += chunk_bytes;
        AssistantStreamTiming {
            first_chunk_bytes,
            streamed_bytes: self.bytes,
            elapsed_ms: received_at.duration_since(first_at).as_millis() as u64,
        }
    }
}
