use super::tool_calls::ToolCall;
use super::turn::TurnState;
use super::wire::{content_text, plan_text};
use crate::ProviderError;
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

pub(super) fn launch_tag(value: &Value) -> Option<&str> {
    value
        .pointer("/_meta/claudeCode/parentToolUseId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

#[derive(Default)]
struct Lane {
    message: Option<TurnItemId>,
    reasoning: Option<TurnItemId>,
    plan: Option<TurnItemId>,
}

#[derive(Default)]
pub(super) struct Subagents {
    lanes: HashMap<String, Lane>,
    calls: HashMap<String, String>,
}

impl TurnState {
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

    pub(super) async fn begin_request(
        &mut self,
        call: &Value,
    ) -> Result<Option<TurnItemId>, ProviderError> {
        let session = self.asking_session(call);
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
