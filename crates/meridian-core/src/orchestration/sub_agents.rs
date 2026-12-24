//! What a user asks of one sub-agent while its turn runs. A sub-agent goes by
//! the tool call that launched it; messages to it are items below that call,
//! never part of the conversation.

use super::{CommandDecision, CommandRejection, DomainEvent, DomainEventKind, EffectIntent};
use super::{existing_thread, find_run};
use crate::domain::{RunStatus, ThreadState, TurnItem, TurnItemKind, TurnItemStatus};
use crate::ids::{RunId, ThreadId, TurnItemId};
use chrono::{DateTime, Utc};

/// The item a command names, and when it was decided.
#[derive(Clone, Copy)]
pub(super) struct Target<'a> {
    pub state: &'a ThreadState,
    pub thread_id: &'a ThreadId,
    pub item_id: &'a TurnItemId,
    pub now: DateTime<Utc>,
}

impl<'a> Target<'a> {
    fn item(&self) -> Result<&'a TurnItem, CommandRejection> {
        existing_thread(self.state, self.thread_id)?;
        self.state
            .turn_items
            .iter()
            .find(|item| item.id == *self.item_id)
            .ok_or(CommandRejection::SubAgentMissing)
    }

    /// The call that launched the sub-agent, and its turn, while that runs.
    fn launch(&self) -> Result<(&'a TurnItem, &'a RunId), CommandRejection> {
        let launch = self.item()?;
        let run_id = launch
            .run_id
            .as_ref()
            .filter(|_| launch.kind == TurnItemKind::ToolCall)
            .ok_or(CommandRejection::SubAgentMissing)?;
        let status = &find_run(self.state, self.thread_id, run_id)?.status;
        if !status.is_active() || matches!(status, RunStatus::Queued | RunStatus::Interrupting) {
            return Err(CommandRejection::SubAgentNotWorking);
        }
        Ok((launch, run_id))
    }

    /// Whether the sub-agent, or one below it, is at work.
    fn works(&self, launch: &TurnItem) -> bool {
        // A plan stays open for as long as it can still change, and a message
        // on its way is the user's doing.
        let open = |item: &&TurnItem| {
            item.status == TurnItemStatus::Streaming
                && !matches!(item.kind, TurnItemKind::Plan | TurnItemKind::UserMessage)
        };
        self.state.turn_items.iter().filter(open).any(|item| {
            // An item's launch always came before it, so this walk ends.
            let mut next = Some(item);
            while let Some(item) = next {
                if item.id == launch.id {
                    return true;
                }
                next = item.parent_item_id.as_ref().and_then(|parent| {
                    let mut items = self.state.turn_items.iter();
                    items.find(|item| item.id == *parent)
                });
            }
            false
        })
    }

    fn updated(&self, item: TurnItem) -> DomainEvent {
        DomainEvent::new(
            self.thread_id.clone(),
            item.run_id.clone(),
            self.now,
            DomainEventKind::TurnItemUpdated { item },
        )
    }

    /// A new item below the launch.
    fn below(
        &self,
        launch: &TurnItem,
        id: TurnItemId,
        kind: TurnItemKind,
        status: TurnItemStatus,
        text: &str,
    ) -> DomainEvent {
        self.updated(TurnItem {
            id,
            thread_id: self.thread_id.clone(),
            run_id: launch.run_id.clone(),
            parent_item_id: Some(launch.id.clone()),
            ordinal: self.state.next_item_ordinal(),
            kind,
            status,
            title: None,
            text: Some(text.to_owned()),
            payload: None,
            created_at: self.now,
            updated_at: self.now,
        })
    }
}

/// Asks a sub-agent and those below it to stop. Asking twice is asking once.
pub(super) fn stop(target: Target<'_>) -> Result<CommandDecision, CommandRejection> {
    let (launch, run_id) = target.launch()?;
    if !target.works(launch) {
        return Err(CommandRejection::SubAgentNotWorking);
    }
    if launch.stop_requested() {
        return Ok(CommandDecision::default());
    }
    let mut item = launch.clone();
    item.set_stop_requested(true);
    Ok(CommandDecision {
        events: vec![target.updated(item)],
        effects: vec![EffectIntent::StopSubAgent {
            thread_id: target.thread_id.clone(),
            run_id: run_id.clone(),
            item_id: launch.id.clone(),
        }],
    })
}

/// The agent could not be asked to stop the sub-agent, which works on.
pub(super) fn stop_failed(
    target: Target<'_>,
    error: &str,
) -> Result<CommandDecision, CommandRejection> {
    let (launch, _) = target.launch()?;
    if !launch.stop_requested() {
        return Ok(CommandDecision::default());
    }
    let mut item = launch.clone();
    item.set_stop_requested(false);
    let mut events = vec![target.updated(item)];
    if target.works(launch) {
        events.push(target.below(
            launch,
            TurnItemId::new(),
            TurnItemKind::Error,
            TurnItemStatus::Failed,
            error,
        ));
    }
    Ok(CommandDecision {
        events,
        effects: vec![],
    })
}

/// Sends a sub-agent a message. The client chooses `message_id`, so a retried
/// request is not a second message.
pub(super) fn message(
    target: Target<'_>,
    message_id: &TurnItemId,
    text: &str,
) -> Result<CommandDecision, CommandRejection> {
    let mut items = target.state.turn_items.iter();
    if items.any(|item| item.id == *message_id) {
        return Ok(CommandDecision::default());
    }
    if text.trim().is_empty() {
        return Err(CommandRejection::EmptyMessage);
    }
    let (launch, run_id) = target.launch()?;
    if launch.status != TurnItemStatus::Streaming || launch.stop_requested() {
        return Err(CommandRejection::SubAgentNotWorking);
    }
    Ok(CommandDecision {
        events: vec![target.below(
            launch,
            message_id.clone(),
            TurnItemKind::UserMessage,
            TurnItemStatus::Streaming,
            text,
        )],
        effects: vec![EffectIntent::MessageSubAgent {
            thread_id: target.thread_id.clone(),
            run_id: run_id.clone(),
            item_id: launch.id.clone(),
            message_id: message_id.clone(),
        }],
    })
}

/// Records whether the message in `target` arrived. Its turn may have ended
/// meanwhile, which does not change what the sub-agent got.
pub(super) fn message_settled(
    target: Target<'_>,
    error: Option<&str>,
) -> Result<CommandDecision, CommandRejection> {
    let mut item = target.item()?.clone();
    if item.kind != TurnItemKind::UserMessage || item.parent_item_id.is_none() {
        return Err(CommandRejection::SubAgentMissing);
    }
    item.status = match error {
        Some(_) => TurnItemStatus::Failed,
        None => TurnItemStatus::Completed,
    };
    item.payload = error.map(|error| serde_json::json!({ "error": error }));
    item.updated_at = target.now;
    Ok(CommandDecision {
        events: vec![target.updated(item)],
        effects: vec![],
    })
}
