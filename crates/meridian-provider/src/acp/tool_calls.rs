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
        // A launch that returned names the sub-agent it started.
        self.link_child(external_id).await?;
        let status = self.tool_status(external_id);
        let open = status.is_open();
        let asks = |tool: &ToolCall| tool.payload.get("name") == Some(&Value::from("question"));
        if self.session.opencode && open && self.tools.get(external_id).is_some_and(asks) {
            // OpenCode starts the tool before asking. Only show the tool
            // if it finishes without an elicitation to replace it.
            return Ok(());
        }
        if !open {
            // A launch that returned has the last word of its sub-agent.
            self.settle_subagent(external_id, None).await?;
        }
        self.emit_tool(external_id).await
    }

    /// A launch whose sub-agent has a session of its own lasts as long as that
    /// does, whatever the call says.
    pub(super) fn tool_status(&self, call: &str) -> TurnItemStatus {
        self.children.status_of(call).unwrap_or_else(|| {
            let tool = self.tools.get(call);
            let status = tool.and_then(|tool| tool.payload.get("status"));
            tool_status(status.and_then(Value::as_str))
        })
    }

    /// Records the tool call `call` as it now stands.
    pub(super) async fn emit_tool(&mut self, call: &str) -> Result<(), ProviderError> {
        let Some(tool) = self.tools.get(call) else {
            return Ok(());
        };
        let mut payload = tool.payload.clone();
        self.children.describe(call, &mut payload);
        let title = payload
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let text = tool_text(payload.get("content"));
        let event = self.item(
            tool.item_id.clone(),
            TurnItemKind::ToolCall,
            self.tool_status(call),
            title,
            text,
            Some(Value::Object(payload)),
            false,
        );
        self.emit(event.launched_by(tool.parent.clone())).await
    }
}
