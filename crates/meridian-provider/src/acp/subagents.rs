//! Telling a sub-agent's work apart from the agent's own.
//!
//! Claude Code runs sub-agents inside the session that launched them. Their
//! updates differ from the agent's own only by a tag that names the launching
//! tool call, and later updates of the same tool call may leave the tag out.

use super::TurnState;
use super::tool_calls::ToolCall;
use super::wire::{content_text, plan_text};
use crate::ProviderError;
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// The tool call that launched the sub-agent `value` came from.
pub(super) fn launch_tag(value: &Value) -> Option<&str> {
    value
        .pointer("/_meta/claudeCode/parentToolUseId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

/// What one sub-agent has open in the timeline.
#[derive(Default)]
struct Lane {
    message: Option<TurnItemId>,
    reasoning: Option<TurnItemId>,
    plan: Option<TurnItemId>,
}

/// The sub-agents of a prompt, by the tool call that launched each.
#[derive(Default)]
pub(super) struct Subagents {
    lanes: HashMap<String, Lane>,
    /// The launch each sub-agent tool call was first seen under.
    calls: HashMap<String, String>,
}

impl TurnState {
    /// The launch behind an update or a tool call in a request, or `None`
    /// for the agent's own. A tool call belongs to whoever it was first seen
    /// with, so an update without the tag cannot move it.
    pub(super) fn launch_of(&mut self, value: &Value) -> Option<String> {
        let tag = launch_tag(value);
        let Some(call) = value.get("toolCallId").and_then(Value::as_str) else {
            return tag.map(str::to_owned);
        };
        if let Some(launch) = self.subagents.calls.get(call) {
            return Some(launch.clone());
        }
        if self.tools.contains_key(call) {
            return None;
        }
        let launch = tag.filter(|launch| *launch != call)?.to_owned();
        self.subagents.calls.insert(call.to_owned(), launch.clone());
        Some(launch)
    }

    /// The timeline item of a launch. A sub-agent can outlive the turn or
    /// prompt that launched it, so one that is not known here gets a row of
    /// its own rather than passing for the agent.
    pub(super) async fn launch_item(&mut self, launch: &str) -> Result<TurnItemId, ProviderError> {
        if let Some(tool) = self.tools.get(launch) {
            return Ok(tool.item_id.clone());
        }
        let payload = Map::from_iter([
            ("toolCallId".to_owned(), json!(launch)),
            ("title".to_owned(), json!("Sub-agent")),
            ("status".to_owned(), json!("in_progress")),
        ]);
        let item_id = TurnItemId::new();
        self.tools.insert(
            launch.to_owned(),
            ToolCall {
                item_id: item_id.clone(),
                parent: None,
                payload: payload.clone(),
            },
        );
        self.emit(self.item(
            item_id.clone(),
            TurnItemKind::ToolCall,
            TurnItemStatus::Streaming,
            Some("Sub-agent".to_owned()),
            None,
            Some(Value::Object(payload)),
            false,
        ))
        .await?;
        Ok(item_id)
    }

    /// Records an update as the work of the sub-agent behind `launch`. The
    /// agent's own reply, thought and plan stay as they are.
    pub(super) async fn on_subagent_update(
        &mut self,
        launch: &str,
        update: &Value,
    ) -> Result<(), ProviderError> {
        let kind = update.get("sessionUpdate").and_then(Value::as_str);
        let (text, item_kind) = match kind {
            Some("agent_message_chunk") => (
                content_text(update.get("content")),
                TurnItemKind::AssistantMessage,
            ),
            Some("agent_thought_chunk") => {
                (content_text(update.get("content")), TurnItemKind::Reasoning)
            }
            Some("plan") => (Some(plan_text(&update["entries"])), TurnItemKind::Plan),
            Some("tool_call" | "tool_call_update") => {
                let parent = self.launch_item(launch).await?;
                self.settle_subagent(launch, None).await?;
                return self.on_tool_call(update, Some(parent)).await;
            }
            _ => return Ok(()),
        };
        let is_plan = item_kind == TurnItemKind::Plan;
        let Some(text) = text.filter(|text| is_plan || !text.is_empty()) else {
            return Ok(());
        };
        let parent = self.launch_item(launch).await?;
        self.settle_subagent(launch, Some(&item_kind)).await?;
        let lane = self.subagents.lanes.entry(launch.to_owned()).or_default();
        let slot = match item_kind {
            TurnItemKind::AssistantMessage => &mut lane.message,
            TurnItemKind::Reasoning => &mut lane.reasoning,
            _ => &mut lane.plan,
        };
        let item_id = slot.get_or_insert_with(TurnItemId::new).clone();
        let event = self.item(
            item_id,
            item_kind,
            TurnItemStatus::Streaming,
            is_plan.then(|| "Plan".to_owned()),
            Some(text),
            is_plan.then(|| json!({ "entries": update["entries"] })),
            !is_plan,
        );
        self.emit(event.launched_by(Some(parent))).await
    }

    /// Closes the text and thought a sub-agent has open, except one of kind
    /// `keep` that is about to grow. Nothing announces their end.
    pub(super) async fn settle_subagent(
        &mut self,
        launch: &str,
        keep: Option<&TurnItemKind>,
    ) -> Result<(), ProviderError> {
        let Some(lane) = self.subagents.lanes.get_mut(launch) else {
            return Ok(());
        };
        let mut closed = Vec::new();
        for (kind, slot) in [
            (TurnItemKind::AssistantMessage, &mut lane.message),
            (TurnItemKind::Reasoning, &mut lane.reasoning),
        ] {
            if keep != Some(&kind)
                && let Some(item_id) = slot.take()
            {
                closed.push((item_id, kind));
            }
        }
        for (item_id, kind) in closed {
            self.emit(self.item(
                item_id,
                kind,
                TurnItemStatus::Completed,
                None,
                None,
                None,
                false,
            ))
            .await?;
        }
        Ok(())
    }

    /// Forgets the sub-agents of a prompt that ended for a follow-up, all but
    /// those whose launch is among the calls still `working`.
    pub(super) async fn end_subagents(
        &mut self,
        working: &HashSet<String>,
    ) -> Result<(), ProviderError> {
        let launches = self.subagents.lanes.keys();
        let over: Vec<String> = launches
            .filter(|launch| !working.contains(*launch))
            .cloned()
            .collect();
        for launch in over {
            self.settle_subagent(&launch, None).await?;
            self.subagents.lanes.remove(&launch);
        }
        self.subagents
            .calls
            .retain(|_, launch| working.contains(launch));
        Ok(())
    }

    /// Prepares the timeline for the request `call`, whose tool call and
    /// session say who asks, and returns the item to show it under when a
    /// sub-agent does. Only the asker was cut off, so only its open thought
    /// ends.
    pub(super) async fn begin_request(
        &mut self,
        call: &Value,
    ) -> Result<Option<TurnItemId>, ProviderError> {
        let session = call["sessionId"].as_str().unwrap_or_default();
        let launch = if self.children.knows(session) {
            Some(self.child_launch(session).await?)
        } else {
            self.launch_of(&call["toolCall"])
        };
        let Some(launch) = launch else {
            self.settle_reasoning().await?;
            return Ok(None);
        };
        self.settle_subagent(&launch, None).await?;
        self.launch_item(&launch).await.map(Some)
    }
}
