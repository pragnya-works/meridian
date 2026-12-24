use super::{ItemStream, ReasoningSource, Tracked};
use crate::ProviderError;
use crate::event::{AssistantStream, ProviderEvent};
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_core::ids::{MessageId, TurnItemId};
use serde_json::Value;
use std::time::Instant;

impl ItemStream {
    pub(super) async fn message_suffix(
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

    pub(super) async fn reasoning_text(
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

    pub(super) async fn close_message(&mut self, codex_id: &str) -> Result<(), ProviderError> {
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
}

pub(super) fn reasoning_summary(item: &Value) -> Option<String> {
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
