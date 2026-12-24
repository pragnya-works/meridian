//! The timeline of one Codex thread: its messages, thoughts, tool calls and
//! plan. The conversation's thread has one, and so does each sub-agent.

use super::items::ToolSummary;
use crate::{AssistantStream, ProviderError, ProviderEvent};
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_core::ids::{MessageId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Instant;
use tokio::sync::mpsc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReasoningSource {
    Summary,
    Raw,
}

enum Tracked {
    Message {
        id: MessageId,
        /// The row a sub-agent's message gets. It is activity rather than a
        /// reply, so it is not part of the conversation.
        item_id: TurnItemId,
        open: bool,
        streamed: usize,
        timing: AssistantStream,
    },
    Item {
        id: TurnItemId,
        kind: TurnItemKind,
        open: bool,
        source: Option<ReasoningSource>,
        payload: Option<Value>,
    },
}

impl Tracked {
    /// A message that has text on screen and has not ended.
    fn shown_open(&self) -> bool {
        matches!(self, Self::Message { open: true, streamed, .. } if *streamed > 0)
    }
}

pub(super) struct ItemStream {
    events: mpsc::Sender<ProviderEvent>,
    thread_id: ThreadId,
    run_id: RunId,
    /// The tool call that launched this thread, when it is a sub-agent's.
    parent: Option<TurnItemId>,
    items: HashMap<String, Tracked>,
    plan: Option<TurnItemId>,
}

impl ItemStream {
    pub(super) fn new(
        events: mpsc::Sender<ProviderEvent>,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Self {
        Self {
            events,
            thread_id,
            run_id,
            parent: None,
            items: HashMap::new(),
            plan: None,
        }
    }

    pub(super) fn run_id(&self) -> &RunId {
        &self.run_id
    }

    /// An empty timeline for the sub-agent that `launch` started.
    pub(super) fn below(&self, launch: TurnItemId) -> Self {
        Self {
            parent: Some(launch),
            ..Self::new(
                self.events.clone(),
                self.thread_id.clone(),
                self.run_id.clone(),
            )
        }
    }

    /// The tool call that launched the thread behind this timeline.
    pub(super) fn launch(&self) -> Option<&TurnItemId> {
        self.parent.as_ref()
    }

    /// The timeline item of a Codex item seen before.
    pub(super) fn item_id(&self, codex_id: &str) -> Option<&TurnItemId> {
        match self.items.get(codex_id)? {
            Tracked::Item { id, .. } => Some(id),
            Tracked::Message { .. } => None,
        }
    }

    pub(super) async fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.events
            .send(event)
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }

    #[expect(clippy::too_many_arguments, reason = "wire fields")]
    pub(super) fn update(
        &self,
        item_id: TurnItemId,
        kind: TurnItemKind,
        status: TurnItemStatus,
        title: Option<String>,
        text: Option<String>,
        payload: Option<Value>,
        append_text: bool,
    ) -> ProviderEvent {
        ProviderEvent::TurnItemUpdate {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            item_id,
            parent_item_id: self.parent.clone(),
            kind,
            status,
            title,
            text,
            payload,
            append_text,
        }
    }

    /// Records progress on an item or the plan. Other notifications are not
    /// about items.
    pub(super) async fn on_notification(
        &mut self,
        method: &str,
        params: &Value,
        received_at: Instant,
    ) -> Result<(), ProviderError> {
        let item_id = params.get("itemId").and_then(Value::as_str).unwrap_or("");
        let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
        match method {
            "item/started" => self.on_item(&params["item"], false).await?,
            "item/completed" => self.on_item(&params["item"], true).await?,
            "item/agentMessage/delta" => {
                self.message_suffix(item_id, delta, Some(received_at))
                    .await?;
            }
            "item/reasoning/summaryTextDelta" => {
                self.reasoning_text(item_id, delta, ReasoningSource::Summary)
                    .await?;
            }
            "item/reasoning/textDelta" => {
                self.reasoning_text(item_id, delta, ReasoningSource::Raw)
                    .await?;
            }
            "item/reasoning/summaryPartAdded" => {
                if let Some(Tracked::Item {
                    source: Some(ReasoningSource::Summary),
                    ..
                }) = self.items.get(item_id)
                {
                    self.reasoning_text(item_id, "\n\n", ReasoningSource::Summary)
                        .await?;
                }
            }
            "item/plan/delta" => {
                let id = self.track(item_id, TurnItemKind::ProposedPlan);
                self.emit(self.update(
                    id,
                    TurnItemKind::ProposedPlan,
                    TurnItemStatus::Streaming,
                    Some("Proposed plan".to_owned()),
                    Some(delta.to_owned()),
                    None,
                    true,
                ))
                .await?;
            }
            "turn/plan/updated" => self.on_plan(params).await?,
            _ => {}
        }
        Ok(())
    }

    fn track(&mut self, codex_id: &str, kind: TurnItemKind) -> TurnItemId {
        let tracked = self
            .items
            .entry(codex_id.to_owned())
            .or_insert_with(|| Tracked::Item {
                id: TurnItemId::new(),
                kind,
                open: true,
                source: None,
                payload: None,
            });
        match tracked {
            Tracked::Item { id, .. } => id.clone(),
            Tracked::Message { .. } => TurnItemId::new(),
        }
    }

    /// Emits the part of an agent message not yet streamed. Completed items
    /// carry the full text, which covers servers that skip deltas.
    async fn message_suffix(
        &mut self,
        codex_id: &str,
        text: &str,
        received_at: Option<Instant>,
    ) -> Result<(), ProviderError> {
        let tracked = self
            .items
            .entry(codex_id.to_owned())
            .or_insert_with(|| Tracked::Message {
                id: MessageId::new(),
                item_id: TurnItemId::new(),
                open: true,
                streamed: 0,
                timing: AssistantStream::default(),
            });
        let Tracked::Message {
            id,
            item_id,
            streamed,
            timing,
            ..
        } = tracked
        else {
            return Ok(());
        };
        let chunk = if received_at.is_some() {
            text
        } else {
            text.get(*streamed..).unwrap_or("")
        };
        if chunk.is_empty() {
            return Ok(());
        }
        *streamed += chunk.len();
        if self.parent.is_some() {
            let item_id = item_id.clone();
            return self
                .emit(self.update(
                    item_id,
                    TurnItemKind::AssistantMessage,
                    TurnItemStatus::Streaming,
                    None,
                    Some(chunk.to_owned()),
                    None,
                    true,
                ))
                .await;
        }
        let event = ProviderEvent::AssistantDelta {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            message_id: id.clone(),
            text: chunk.to_owned(),
            stream_timing: received_at.map(|at| timing.record(at, chunk.len())),
        };
        self.emit(event).await
    }

    /// Codex may stream both a reasoning summary and raw reasoning for the
    /// same item; the first stream seen is kept so text is not duplicated.
    /// Deltas after the item completed are dropped so it is not reopened.
    async fn reasoning_text(
        &mut self,
        codex_id: &str,
        delta: &str,
        source: ReasoningSource,
    ) -> Result<(), ProviderError> {
        let id = self.track(codex_id, TurnItemKind::Reasoning);
        if let Some(Tracked::Item {
            source: kept, open, ..
        }) = self.items.get_mut(codex_id)
            && (!*open || *kept.get_or_insert(source) != source)
        {
            return Ok(());
        }
        if delta.is_empty() {
            return Ok(());
        }
        self.emit(self.update(
            id,
            TurnItemKind::Reasoning,
            TurnItemStatus::Streaming,
            None,
            Some(delta.to_owned()),
            None,
            true,
        ))
        .await
    }

    async fn on_item(&mut self, item: &Value, completed: bool) -> Result<(), ProviderError> {
        let Some(codex_id) = item.get("id").and_then(Value::as_str) else {
            return Ok(());
        };
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        let done = if completed {
            TurnItemStatus::Completed
        } else {
            TurnItemStatus::Streaming
        };
        match kind {
            "userMessage" | "hookPrompt" => Ok(()),
            "agentMessage" => {
                let text = item.get("text").and_then(Value::as_str).unwrap_or("");
                self.message_suffix(codex_id, text, None).await?;
                if completed {
                    self.close_message(codex_id).await?;
                }
                Ok(())
            }
            // The sub-agent's own thread already told how it ended.
            "subAgentActivity"
                if matches!(item["kind"].as_str(), Some("completed" | "interrupted")) =>
            {
                Ok(())
            }
            "reasoning" => {
                let id = self.track(codex_id, TurnItemKind::Reasoning);
                let text = completed.then(|| reasoning_summary(item)).flatten();
                self.close(codex_id, completed);
                self.emit(self.update(id, TurnItemKind::Reasoning, done, None, text, None, false))
                    .await
            }
            "plan" => {
                let id = self.track(codex_id, TurnItemKind::ProposedPlan);
                let text = completed
                    .then(|| item.get("text").and_then(Value::as_str))
                    .flatten()
                    .map(str::to_owned);
                self.close(codex_id, completed);
                self.emit(self.update(
                    id,
                    TurnItemKind::ProposedPlan,
                    done,
                    Some("Proposed plan".to_owned()),
                    text,
                    None,
                    false,
                ))
                .await
            }
            "contextCompaction" => {
                let id = self.track(codex_id, TurnItemKind::Notification);
                self.close(codex_id, completed);
                let title = if completed {
                    "Context compacted"
                } else {
                    "Compacting context"
                };
                self.emit(self.update(
                    id,
                    TurnItemKind::Notification,
                    done,
                    Some(title.to_owned()),
                    None,
                    None,
                    false,
                ))
                .await
            }
            _ => {
                let id = self.track(codex_id, TurnItemKind::ToolCall);
                let summary = ToolSummary::from_item(kind, item, completed);
                if let Some(Tracked::Item { payload, .. }) = self.items.get_mut(codex_id) {
                    *payload = Some(summary.payload.clone());
                }
                self.close(codex_id, completed);
                self.emit(self.update(
                    id,
                    TurnItemKind::ToolCall,
                    summary.status,
                    Some(summary.title),
                    summary.text,
                    Some(summary.payload),
                    false,
                ))
                .await
            }
        }
    }

    fn close(&mut self, codex_id: &str, completed: bool) {
        if completed && let Some(Tracked::Item { open, .. }) = self.items.get_mut(codex_id) {
            *open = false;
        }
    }

    /// Ends a sub-agent's message. The thread's own replies end with the turn.
    async fn close_message(&mut self, codex_id: &str) -> Result<(), ProviderError> {
        if self.parent.is_none() {
            return Ok(());
        }
        let Some(Tracked::Message { item_id, open, .. }) = self
            .items
            .get_mut(codex_id)
            .filter(|tracked| tracked.shown_open())
        else {
            return Ok(());
        };
        *open = false;
        let item_id = item_id.clone();
        self.emit(self.update(
            item_id,
            TurnItemKind::AssistantMessage,
            TurnItemStatus::Completed,
            None,
            None,
            None,
            false,
        ))
        .await
    }

    /// Items Codex never completed (for example after an interrupt) are
    /// closed so clients do not show them as running forever.
    pub(super) async fn settle_open_items(
        &mut self,
        status: TerminalRunStatus,
    ) -> Result<(), ProviderError> {
        let item_status = match status {
            TerminalRunStatus::Completed => TurnItemStatus::Completed,
            TerminalRunStatus::Failed => TurnItemStatus::Failed,
            _ => TurnItemStatus::Cancelled,
        };
        let sub_agent = self.parent.is_some();
        let open = self
            .items
            .values_mut()
            .filter_map(|tracked| {
                let shown = tracked.shown_open();
                match tracked {
                    Tracked::Item { id, kind, open, .. } if *open => {
                        *open = false;
                        Some((id.clone(), kind.clone()))
                    }
                    Tracked::Message { item_id, open, .. } if sub_agent && shown => {
                        *open = false;
                        Some((item_id.clone(), TurnItemKind::AssistantMessage))
                    }
                    _ => None,
                }
            })
            .collect::<Vec<_>>();
        for (id, kind) in open {
            self.emit(self.update(id, kind, item_status.clone(), None, None, None, false))
                .await?;
        }
        Ok(())
    }

    async fn on_plan(&mut self, params: &Value) -> Result<(), ProviderError> {
        let entries = params
            .get("plan")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|step| {
                let status = match step.get("status").and_then(Value::as_str) {
                    Some("completed") => "completed",
                    Some("inProgress") => "in_progress",
                    _ => "pending",
                };
                json!({
                    "content": step.get("step").and_then(Value::as_str).unwrap_or(""),
                    "status": status,
                })
            })
            .collect::<Vec<_>>();
        let text = entries
            .iter()
            .map(|entry| {
                let mark = match entry["status"].as_str() {
                    Some("completed") => "[x]",
                    Some("in_progress") => "[~]",
                    _ => "[ ]",
                };
                format!("{mark} {}", entry["content"].as_str().unwrap_or(""))
            })
            .collect::<Vec<_>>()
            .join("\n");
        let id = self.plan.get_or_insert_with(TurnItemId::new).clone();
        let payload = json!({
            "entries": entries,
            "explanation": params.get("explanation").cloned().unwrap_or(Value::Null),
        });
        self.emit(self.update(
            id,
            TurnItemKind::Plan,
            TurnItemStatus::Streaming,
            Some("Plan".to_owned()),
            Some(text),
            Some(payload),
            false,
        ))
        .await
    }

    pub(super) fn tracked_payload(&self, params: &Value) -> Option<&Value> {
        let item_id = params.get("itemId").and_then(Value::as_str)?;
        match self.items.get(item_id)? {
            Tracked::Item { payload, .. } => payload.as_ref(),
            Tracked::Message { .. } => None,
        }
    }

    pub(super) fn file_change_paths(&self, params: &Value) -> Vec<String> {
        self.tracked_payload(params)
            .and_then(|payload| payload.get("changes"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|change| change.get("path").and_then(Value::as_str))
            .map(str::to_owned)
            .collect()
    }
}

fn reasoning_summary(item: &Value) -> Option<String> {
    let join = |key: &str| {
        let text = item
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n\n");
        (!text.is_empty()).then_some(text)
    };
    join("summary").or_else(|| join("content"))
}
