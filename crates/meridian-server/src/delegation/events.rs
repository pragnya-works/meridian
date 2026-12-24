//! Turns what a sub-agent's own turn reports into items of the turn that
//! started it, below the sub-agent's row.

use super::turn::{Task, Turn};
use meridian_core::domain::{ProviderRequestKind, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{MessageId, RuntimeRequestId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_core::user_input::InputStatus;
use meridian_provider::ProviderEvent;
use serde_json::{Value, json};
use std::collections::HashMap;

/// How an agent's work ended.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Outcome {
    pub status: TerminalRunStatus,
    pub error: Option<String>,
    /// Its last reply.
    pub answer: String,
}

impl Outcome {
    pub fn stopped() -> Self {
        Self {
            status: TerminalRunStatus::Cancelled,
            error: None,
            answer: String::new(),
        }
    }

    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            status: TerminalRunStatus::Failed,
            error: Some(error.into()),
            answer: String::new(),
        }
    }
}

/// The row of a sub-agent. While it works it says that it can be stopped and
/// written to.
pub(super) fn row(turn: &Turn, task: &Task, status: TurnItemStatus) -> ProviderEvent {
    let open = status.is_open();
    let payload = json!({
        "launchesAgent": true,
        "stoppable": open,
        "messageable": open,
        "agent": task.agent,
        "rawInput": { "prompt": task.brief },
    });
    item(
        turn,
        task.launch.clone(),
        task.parent.clone(),
        TurnItemKind::ToolCall,
        status,
        Some(task.title.clone()),
        None,
        Some(payload),
    )
}

#[allow(clippy::too_many_arguments, reason = "the fields of one item")]
fn item(
    turn: &Turn,
    item_id: TurnItemId,
    parent_item_id: Option<TurnItemId>,
    kind: TurnItemKind,
    status: TurnItemStatus,
    title: Option<String>,
    text: Option<String>,
    payload: Option<Value>,
) -> ProviderEvent {
    ProviderEvent::TurnItemUpdate {
        thread_id: turn.thread_id.clone(),
        run_id: turn.run_id.clone(),
        item_id,
        parent_item_id,
        kind,
        status,
        title,
        text,
        payload,
        append_text: false,
    }
}

/// What one sub-agent has reported so far.
pub(super) struct Report {
    launch: TurnItemId,
    /// The items of its replies, in the order they began.
    replies: Vec<(MessageId, TurnItemId, String)>,
    /// Its other items that are still open.
    open: HashMap<TurnItemId, TurnItemKind>,
    /// What it asked the user and has not been seen to take back, and whether
    /// that was a question rather than an approval.
    asked: HashMap<RuntimeRequestId, bool>,
}

impl Report {
    pub fn new(launch: TurnItemId) -> Self {
        Self {
            launch,
            replies: Vec::new(),
            open: HashMap::new(),
            asked: HashMap::new(),
        }
    }

    /// `event` as part of the turn, or `None` for what only concerns the
    /// sub-agent's own session.
    pub fn translate(&mut self, turn: &Turn, event: ProviderEvent) -> Option<ProviderEvent> {
        match event {
            ProviderEvent::AssistantDelta {
                message_id, text, ..
            } => {
                let at = self.replies.iter().position(|(id, _, _)| *id == message_id);
                let at = at.unwrap_or_else(|| {
                    self.replies
                        .push((message_id, TurnItemId::new(), String::new()));
                    self.replies.len() - 1
                });
                let (_, item_id, so_far) = &mut self.replies[at];
                so_far.push_str(&text);
                let item_id = item_id.clone();
                turn.owns(item_id.clone(), &self.launch);
                let mut event = item(
                    turn,
                    item_id,
                    Some(self.launch.clone()),
                    TurnItemKind::AssistantMessage,
                    TurnItemStatus::Streaming,
                    None,
                    Some(text),
                    None,
                );
                if let ProviderEvent::TurnItemUpdate { append_text, .. } = &mut event {
                    *append_text = true;
                }
                Some(event)
            }
            ProviderEvent::TurnItemUpdate {
                item_id,
                parent_item_id,
                kind,
                status,
                title,
                text,
                payload,
                append_text,
                ..
            } => {
                if status.is_open() {
                    self.open.insert(item_id.clone(), kind.clone());
                } else {
                    self.open.remove(&item_id);
                }
                turn.owns(item_id.clone(), &self.launch);
                Some(ProviderEvent::TurnItemUpdate {
                    thread_id: turn.thread_id.clone(),
                    run_id: turn.run_id.clone(),
                    item_id,
                    parent_item_id: parent_item_id.or_else(|| Some(self.launch.clone())),
                    kind,
                    status,
                    title,
                    text,
                    payload,
                    append_text,
                })
            }
            ProviderEvent::PermissionRequested {
                request_id,
                parent_item_id,
                kind,
                prompt,
                payload,
                ..
            } => {
                let question = kind == ProviderRequestKind::UserInput;
                self.asked.insert(request_id.clone(), question);
                Some(ProviderEvent::PermissionRequested {
                    thread_id: turn.thread_id.clone(),
                    run_id: turn.run_id.clone(),
                    request_id,
                    parent_item_id: parent_item_id.or_else(|| Some(self.launch.clone())),
                    kind,
                    prompt,
                    payload,
                })
            }
            ProviderEvent::PermissionWithdrawn { request_id, .. } => {
                self.asked.remove(&request_id);
                Some(ProviderEvent::PermissionWithdrawn {
                    thread_id: turn.thread_id.clone(),
                    request_id,
                })
            }
            ProviderEvent::UserInputClosed {
                request_id, status, ..
            } => {
                self.asked.remove(&request_id);
                Some(ProviderEvent::UserInputClosed {
                    thread_id: turn.thread_id.clone(),
                    request_id,
                    status,
                })
            }
            // Its session, context window and turn are its own.
            ProviderEvent::TurnStarted { .. }
            | ProviderEvent::SessionBound { .. }
            | ProviderEvent::ContextUsage { .. }
            | ProviderEvent::TurnFinished { .. } => None,
        }
    }

    /// The last reply it gave.
    pub fn answer(&self) -> String {
        let mut replies = self.replies.iter().rev();
        replies
            .find(|(_, _, text)| !text.trim().is_empty())
            .map(|(_, _, text)| text.clone())
            .unwrap_or_default()
    }

    /// Closes what the sub-agent left open, and says why it failed.
    pub fn settle(&mut self, turn: &Turn, outcome: &Outcome) -> Vec<ProviderEvent> {
        let status = match outcome.status {
            TerminalRunStatus::Completed => TurnItemStatus::Completed,
            TerminalRunStatus::Failed => TurnItemStatus::Failed,
            TerminalRunStatus::Cancelled | TerminalRunStatus::Interrupted => {
                TurnItemStatus::Cancelled
            }
        };
        let parent = Some(self.launch.clone());
        let replies = self.replies.iter();
        let replies = replies.map(|(_, id, _)| (id.clone(), TurnItemKind::AssistantMessage));
        let mut events: Vec<_> = replies
            .chain(self.open.drain())
            .map(|(id, kind)| {
                item(
                    turn,
                    id,
                    parent.clone(),
                    kind,
                    status.clone(),
                    None,
                    None,
                    None,
                )
            })
            .collect();
        // Nobody waits for an answer any more. One already given stands.
        for (request_id, question) in self.asked.drain() {
            let thread_id = turn.thread_id.clone();
            events.push(if question {
                ProviderEvent::UserInputClosed {
                    thread_id,
                    request_id,
                    status: InputStatus::Closed,
                }
            } else {
                ProviderEvent::PermissionWithdrawn {
                    thread_id,
                    request_id,
                }
            });
        }
        if let Some(error) = &outcome.error {
            events.push(item(
                turn,
                TurnItemId::new(),
                parent,
                TurnItemKind::Error,
                TurnItemStatus::Failed,
                Some("Sub-agent failed".to_owned()),
                Some(error.clone()),
                None,
            ));
        }
        events
    }
}
