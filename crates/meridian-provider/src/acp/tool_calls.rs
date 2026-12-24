//! Tool calls as an agent reports them: one item each, whose payload is every
//! field the agent has sent for it so far.

use super::TurnState;
use super::wire::{tool_status, tool_text};
use crate::ProviderError;
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use serde_json::{Map, Value};

pub(super) struct ToolCall {
    pub item_id: TurnItemId,
    /// The launch of the sub-agent that made this call.
    pub parent: Option<TurnItemId>,
    pub payload: Map<String, Value>,
}

impl TurnState {
    pub(super) async fn on_tool_call(
        &mut self,
        update: &Value,
        parent: Option<TurnItemId>,
    ) -> Result<(), ProviderError> {
        let Some(external_id) = update.get("toolCallId").and_then(Value::as_str) else {
            return Ok(());
        };
        if update.get("name").and_then(Value::as_str) == Some("AskUserQuestion")
            || update
                .pointer("/_meta/claudeCode/toolName")
                .and_then(Value::as_str)
                == Some("AskUserQuestion")
        {
            self.question_tools.insert(external_id.to_owned());
        }
        if self.question_tools.contains(external_id) {
            return Ok(());
        }
        let tool = self
            .tools
            .entry(external_id.to_owned())
            .or_insert_with(|| ToolCall {
                item_id: TurnItemId::new(),
                parent,
                payload: Map::new(),
            });
        if let Value::Object(fields) = update {
            for (key, value) in fields {
                if key != "sessionUpdate" && !value.is_null() {
                    tool.payload.insert(key.clone(), value.clone());
                }
            }
        }
        let payload = Value::Object(tool.payload.clone());
        let item_id = tool.item_id.clone();
        let parent = tool.parent.clone();
        let status = tool_status(payload.get("status").and_then(Value::as_str));
        let open = matches!(status, TurnItemStatus::Pending | TurnItemStatus::Streaming);
        if self.session.opencode && payload["name"] == "question" && open {
            // OpenCode starts the tool before asking. Only show the tool
            // if it finishes without an elicitation to replace it.
            return Ok(());
        }
        if !open {
            // A launch that returned has the last word of its sub-agent.
            self.settle_subagent(external_id, None).await?;
        }
        let title = payload
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let text = tool_text(payload.get("content"));
        let event = self.item(
            item_id,
            TurnItemKind::ToolCall,
            status,
            title,
            text,
            Some(payload),
            false,
        );
        self.emit(event.launched_by(parent)).await
    }
}
