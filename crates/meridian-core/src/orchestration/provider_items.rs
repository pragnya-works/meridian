//! What a provider reports while a turn runs: messages, timeline items and
//! requests for the user.

use super::{
    CommandDecision, CommandRejection, DomainEvent, DomainEventKind, find_run, sub_agents,
};
use crate::domain::{
    AssistantStreamTiming, Message, MessageRole, MessageStatus, PermissionDecision,
    ProviderRequestKind, RunStatus, RuntimeRequest, ThreadState, TurnItem, TurnItemKind,
    TurnItemStatus,
};
use crate::ids::{MessageId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use crate::user_input::InputStatus;
use chrono::{DateTime, Utc};
use serde_json::Value;

/// The turn a report belongs to and when it arrived.
#[derive(Clone, Copy)]
pub(super) struct Report<'a> {
    pub state: &'a ThreadState,
    pub thread_id: &'a ThreadId,
    pub run_id: &'a RunId,
    pub now: DateTime<Utc>,
}

impl Report<'_> {
    fn decision(self, kinds: impl IntoIterator<Item = DomainEventKind>) -> CommandDecision {
        CommandDecision {
            events: kinds
                .into_iter()
                .map(|kind| {
                    DomainEvent::new(
                        self.thread_id.clone(),
                        Some(self.run_id.clone()),
                        self.now,
                        kind,
                    )
                })
                .collect(),
            effects: vec![],
        }
    }

    fn running(self) -> Result<Self, CommandRejection> {
        if find_run(self.state, self.thread_id, self.run_id)?
            .status
            .is_terminal()
        {
            return Err(CommandRejection::RunAlreadyTerminal);
        }
        Ok(self)
    }

    /// Whether `id` is a tool call of this turn, and so may have launched a
    /// sub-agent.
    fn launched(self, id: &TurnItemId) -> bool {
        self.state.turn_items.iter().any(|item| {
            item.id == *id
                && item.run_id.as_ref() == Some(self.run_id)
                && item.kind == TurnItemKind::ToolCall
        })
    }
}

pub(super) fn assistant_message(
    report: Report<'_>,
    message_id: &MessageId,
    text: &str,
    delta: bool,
    stream_timing: Option<AssistantStreamTiming>,
) -> Result<CommandDecision, CommandRejection> {
    let Report {
        state,
        thread_id,
        run_id,
        now,
    } = report.running()?;
    let existing = state
        .messages
        .iter()
        .find(|message| message.id == *message_id);
    let mut message = existing.cloned().unwrap_or_else(|| Message {
        id: message_id.clone(),
        thread_id: thread_id.clone(),
        run_id: Some(run_id.clone()),
        role: MessageRole::Assistant,
        text: String::new(),
        attachments: vec![],
        status: MessageStatus::Streaming,
        created_at: now,
        updated_at: now,
    });
    if delta {
        message.text.push_str(text);
    } else {
        message.text = text.to_owned();
    }
    message.updated_at = now;

    // Each assistant message owns one timeline item so text that
    // arrives between tool calls keeps its position in the turn.
    let existing_item = state.turn_items.iter().find(|item| {
        item.kind == TurnItemKind::AssistantMessage
            && item
                .payload
                .as_ref()
                .and_then(|payload| payload.get("message_id"))
                .and_then(Value::as_str)
                == Some(message_id.as_str())
    });
    let mut payload = serde_json::json!({ "message_id": message_id });
    let timing =
        stream_timing.or_else(|| existing_item.filter(|_| delta)?.assistant_stream_timing());
    if let Some(timing) = timing {
        payload["stream_timing"] = serde_json::json!(timing);
    }
    let item = TurnItem {
        id: existing_item
            .map(|item| item.id.clone())
            .unwrap_or_else(TurnItemId::new),
        thread_id: thread_id.clone(),
        run_id: Some(run_id.clone()),
        parent_item_id: None,
        ordinal: existing_item
            .map(|item| item.ordinal)
            .unwrap_or_else(|| state.next_item_ordinal()),
        kind: TurnItemKind::AssistantMessage,
        status: TurnItemStatus::Streaming,
        title: None,
        text: Some(message.text.clone()),
        payload: Some(payload),
        created_at: existing_item.map(|item| item.created_at).unwrap_or(now),
        updated_at: now,
    };
    Ok(report.decision([
        DomainEventKind::MessageUpdated { message },
        DomainEventKind::TurnItemUpdated { item },
    ]))
}

/// The fields of one item report, as the provider sent them.
pub(super) struct ItemUpdate<'a> {
    pub item_id: &'a TurnItemId,
    pub parent_item_id: Option<&'a TurnItemId>,
    pub kind: &'a TurnItemKind,
    pub status: &'a TurnItemStatus,
    pub title: Option<&'a String>,
    pub text: Option<&'a String>,
    pub payload: Option<&'a Value>,
    pub append_text: bool,
}

/// Creates or updates an item. Who produced an item is settled when it first
/// appears, and its launching tool call must already be in the turn, so the
/// items of a turn always form a tree.
pub(super) fn turn_item(
    report: Report<'_>,
    update: ItemUpdate<'_>,
) -> Result<CommandDecision, CommandRejection> {
    let Report {
        state,
        thread_id,
        run_id,
        now,
    } = report.running()?;
    let existing = state
        .turn_items
        .iter()
        .find(|item| item.id == *update.item_id && item.run_id.as_ref() == Some(run_id));
    let parent_item_id = match existing {
        Some(item) => item.parent_item_id.as_ref(),
        None => update.parent_item_id,
    };
    if existing.is_none() && parent_item_id.is_some_and(|parent| !report.launched(parent)) {
        return Err(CommandRejection::ParentItemMissing);
    }
    let mut item = TurnItem {
        id: update.item_id.clone(),
        thread_id: thread_id.clone(),
        run_id: Some(run_id.clone()),
        parent_item_id: parent_item_id.cloned(),
        ordinal: existing
            .map(|item| item.ordinal)
            .unwrap_or_else(|| state.next_item_ordinal()),
        kind: update.kind.clone(),
        status: update.status.clone(),
        title: update
            .title
            .cloned()
            .or_else(|| existing.and_then(|item| item.title.clone())),
        text: match (update.text, existing.and_then(|item| item.text.as_ref())) {
            (Some(text), Some(previous)) if update.append_text => Some(format!("{previous}{text}")),
            (Some(text), _) => Some(text.clone()),
            (None, previous) => previous.cloned(),
        },
        payload: update
            .payload
            .cloned()
            .or_else(|| existing.and_then(|item| item.payload.clone())),
        created_at: existing.map(|item| item.created_at).unwrap_or(now),
        updated_at: now,
    };
    // The provider knows nothing of what the user asked. It holds until the
    // sub-agent ends, so one that is launched again starts afresh.
    let works = |status: &TurnItemStatus| {
        matches!(status, TurnItemStatus::Pending | TurnItemStatus::Streaming)
    };
    let stopping = existing.is_some_and(|item| item.stop_requested() && works(&item.status));
    let ended = !works(&item.status);
    item.set_stop_requested(stopping && !ended);
    let stopped = if ended {
        sub_agents::completed_stops(state, &item, now).collect()
    } else {
        vec![]
    };
    let items = std::iter::once(item).chain(stopped);
    Ok(report.decision(items.map(|item| DomainEventKind::TurnItemUpdated { item })))
}

/// A request the agent waits on, before the thread's state decides whether
/// it is still open.
pub(super) struct Ask<'a> {
    pub request_id: &'a RuntimeRequestId,
    pub parent_item_id: Option<&'a TurnItemId>,
    pub kind: &'a ProviderRequestKind,
    pub prompt: &'a str,
    pub payload: Option<&'a Value>,
}

pub(super) fn permission_request(
    report: Report<'_>,
    ask: Ask<'_>,
) -> Result<CommandDecision, CommandRejection> {
    let run = find_run(report.state, report.thread_id, report.run_id)?;
    if report
        .state
        .runtime_requests
        .iter()
        .any(|request| request.id == *ask.request_id)
    {
        return Err(CommandRejection::RuntimeRequestMissing);
    }
    let cancelled = run.status.is_terminal() || run.status == RunStatus::Interrupting;
    let is_question = *ask.kind == ProviderRequestKind::UserInput;
    let request = RuntimeRequest {
        id: ask.request_id.clone(),
        thread_id: report.thread_id.clone(),
        run_id: Some(report.run_id.clone()),
        // An agent is blocked on the answer, so a request is shown without
        // its sub-agent rather than refused when that one is not known.
        parent_item_id: ask
            .parent_item_id
            .filter(|parent| report.launched(parent))
            .cloned(),
        kind: ask.kind.clone(),
        prompt: ask.prompt.to_owned(),
        payload: ask.payload.cloned(),
        created_at: report.now,
        resolved_at: cancelled.then_some(report.now),
        decision: (cancelled && !is_question).then_some(PermissionDecision::Cancel),
        input_status: (cancelled && is_question).then_some(InputStatus::Closed),
    };
    if is_question && !request.question_form().is_some_and(|form| form.is_valid()) {
        return Err(CommandRejection::InvalidUserInput);
    }
    Ok(report.decision([DomainEventKind::RuntimeRequestUpdated { request }]))
}
