//! Turns what a provider reports during a turn into orchestration commands.

use meridian_core::domain::{AgentSession, PermissionDecision};
use meridian_core::ids::CommandId;
use meridian_core::orchestration::{OrchestrationCommand, TerminalRunStatus};
use meridian_provider::ProviderEvent;
use tokio::sync::mpsc;

/// The agent and directory a turn runs on.
pub(crate) struct TurnOrigin {
    pub provider_instance_id: String,
    pub cwd: String,
}

/// Merges provider events that queued up while the previous command was
/// committing. Under load this turns hundreds of token deltas into a few
/// commits; when the runtime keeps up, every event still commits on its own.
/// Returns the merged event and the first event that could not be merged.
pub(crate) fn coalesce(
    mut event: ProviderEvent,
    rx: &mut mpsc::Receiver<ProviderEvent>,
) -> (ProviderEvent, Option<ProviderEvent>) {
    const MAX_MERGED_BYTES: usize = 64 * 1024;
    loop {
        let size = match &event {
            ProviderEvent::AssistantDelta { text, .. } => text.len(),
            ProviderEvent::TurnItemUpdate { text, .. } => text.as_ref().map_or(0, String::len),
            ProviderEvent::ContextUsage { .. } => 0,
            _ => return (event, None),
        };
        if size >= MAX_MERGED_BYTES {
            return (event, None);
        }
        let Ok(next) = rx.try_recv() else {
            return (event, None);
        };
        match (&mut event, next) {
            (
                ProviderEvent::AssistantDelta {
                    message_id,
                    text,
                    stream_timing,
                    ..
                },
                ProviderEvent::AssistantDelta {
                    message_id: next_id,
                    text: next_text,
                    stream_timing: next_timing,
                    ..
                },
            ) if *message_id == next_id => {
                text.push_str(&next_text);
                if next_timing.is_some() {
                    *stream_timing = next_timing;
                }
            }
            (
                ProviderEvent::TurnItemUpdate {
                    item_id,
                    status,
                    title,
                    text,
                    payload,
                    append_text,
                    ..
                },
                ProviderEvent::TurnItemUpdate {
                    item_id: next_id,
                    status: next_status,
                    title: next_title,
                    text: next_text,
                    payload: next_payload,
                    append_text: next_append,
                    ..
                },
            ) if *item_id == next_id && (*append_text == next_append || !next_append) => {
                *status = next_status;
                if next_title.is_some() {
                    *title = next_title;
                }
                if next_payload.is_some() {
                    *payload = next_payload;
                }
                match (text.as_mut(), next_text) {
                    (Some(text), Some(next_text)) if next_append => text.push_str(&next_text),
                    (_, Some(next_text)) => {
                        *text = Some(next_text);
                        *append_text = next_append;
                    }
                    // Only a status changed, so earlier text is still appended.
                    (_, None) => {}
                }
            }
            (
                ProviderEvent::ContextUsage { usage, .. },
                ProviderEvent::ContextUsage { usage: latest, .. },
            ) => *usage = latest,
            (_, next) => return (event, Some(next)),
        }
    }
}

pub(crate) fn provider_event_command(
    event: ProviderEvent,
    origin: &TurnOrigin,
) -> Option<OrchestrationCommand> {
    match event {
        ProviderEvent::SessionBound {
            thread_id,
            run_id,
            session_id,
        } => Some(OrchestrationCommand::ProviderSessionBound {
            command_id: CommandId::new(),
            thread_id,
            session: AgentSession {
                provider_instance_id: origin.provider_instance_id.clone(),
                session_id,
                cwd: origin.cwd.clone(),
                run_id,
            },
        }),
        ProviderEvent::TurnStarted { thread_id, run_id } => {
            Some(OrchestrationCommand::ProviderTurnStarted {
                command_id: CommandId::new(),
                thread_id,
                run_id,
            })
        }
        ProviderEvent::AssistantDelta {
            thread_id,
            run_id,
            message_id,
            text,
            stream_timing,
        } => Some(OrchestrationCommand::ProviderAssistantMessage {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            message_id,
            text,
            delta: true,
            stream_timing,
        }),
        ProviderEvent::TurnItemUpdate {
            thread_id,
            run_id,
            item_id,
            parent_item_id,
            kind,
            status,
            title,
            text,
            payload,
            append_text,
        } => Some(OrchestrationCommand::ProviderTurnItemUpdate {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            item_id,
            parent_item_id,
            kind,
            status,
            title,
            text,
            payload,
            append_text,
        }),
        ProviderEvent::PermissionRequested {
            thread_id,
            run_id,
            request_id,
            parent_item_id,
            kind,
            prompt,
            payload,
        } => Some(OrchestrationCommand::ProviderPermissionRequest {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            request_id,
            parent_item_id,
            kind,
            prompt,
            payload,
        }),
        // Refused if the user answered in the meantime.
        ProviderEvent::PermissionWithdrawn {
            thread_id,
            request_id,
        } => Some(OrchestrationCommand::PermissionResolve {
            command_id: CommandId::new(),
            thread_id,
            request_id,
            decision: PermissionDecision::Cancel,
        }),
        ProviderEvent::UserInputClosed {
            thread_id,
            request_id,
            status,
        } => Some(OrchestrationCommand::ProviderUserInputClosed {
            command_id: CommandId::new(),
            thread_id,
            request_id,
            status,
        }),
        ProviderEvent::ContextUsage {
            thread_id,
            run_id,
            usage,
        } => Some(OrchestrationCommand::ProviderContextUsage {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            provider_instance_id: origin.provider_instance_id.clone(),
            usage,
        }),
        ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status,
            error,
        } => Some(OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            status: match status {
                TerminalRunStatus::Completed => TerminalRunStatus::Completed,
                TerminalRunStatus::Failed => TerminalRunStatus::Failed,
                TerminalRunStatus::Cancelled => TerminalRunStatus::Cancelled,
                TerminalRunStatus::Interrupted => TerminalRunStatus::Interrupted,
            },
            error,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_core::domain::{TurnItemKind, TurnItemStatus};
    use meridian_core::ids::{MessageId, RunId, ThreadId, TurnItemId};

    fn delta(message_id: &MessageId, text: &str) -> ProviderEvent {
        ProviderEvent::AssistantDelta {
            thread_id: ThreadId::parse("thr_test").unwrap(),
            run_id: RunId::parse("run_test").unwrap(),
            message_id: message_id.clone(),
            text: text.to_owned(),
            stream_timing: None,
        }
    }

    fn item(item_id: &TurnItemId, text: &str, append_text: bool) -> ProviderEvent {
        ProviderEvent::TurnItemUpdate {
            thread_id: ThreadId::parse("thr_test").unwrap(),
            run_id: RunId::parse("run_test").unwrap(),
            item_id: item_id.clone(),
            parent_item_id: None,
            kind: TurnItemKind::Reasoning,
            status: TurnItemStatus::Streaming,
            title: None,
            text: Some(text.to_owned()),
            payload: None,
            append_text,
        }
    }

    #[test]
    fn queued_deltas_for_one_message_merge_and_stop_at_other_events() {
        use meridian_core::domain::AssistantStreamTiming;

        let (tx, mut rx) = mpsc::channel(16);
        let first = MessageId::new();
        let second = MessageId::new();
        let timing = AssistantStreamTiming {
            first_chunk_bytes: 1,
            streamed_bytes: 2,
            elapsed_ms: 500,
        };
        let mut second_chunk = delta(&first, "b");
        if let ProviderEvent::AssistantDelta { stream_timing, .. } = &mut second_chunk {
            *stream_timing = Some(timing);
        }
        tx.try_send(second_chunk).unwrap();
        tx.try_send(delta(&first, "c")).unwrap();
        tx.try_send(delta(&second, "x")).unwrap();
        let (merged, next) = coalesce(delta(&first, "a"), &mut rx);
        assert!(
            matches!(merged, ProviderEvent::AssistantDelta { ref text, stream_timing, .. }
            if text == "abc" && stream_timing == Some(timing))
        );
        assert!(
            matches!(next, Some(ProviderEvent::AssistantDelta { ref message_id, .. }) if *message_id == second)
        );
    }

    #[test]
    fn appended_item_text_merges_and_a_replacement_wins() {
        let (tx, mut rx) = mpsc::channel(16);
        let id = TurnItemId::new();
        tx.try_send(item(&id, "2", true)).unwrap();
        tx.try_send(item(&id, "3", true)).unwrap();
        let (merged, next) = coalesce(item(&id, "1", true), &mut rx);
        assert!(next.is_none());
        assert!(matches!(
            merged,
            ProviderEvent::TurnItemUpdate { ref text, append_text: true, .. } if text.as_deref() == Some("123")
        ));

        tx.try_send(item(&id, "final", false)).unwrap();
        let (merged, _) = coalesce(item(&id, "x", true), &mut rx);
        assert!(matches!(
            merged,
            ProviderEvent::TurnItemUpdate { ref text, append_text: false, .. } if text.as_deref() == Some("final")
        ));
    }

    #[test]
    fn closing_an_item_keeps_the_text_still_being_appended() {
        let (tx, mut rx) = mpsc::channel(16);
        let id = TurnItemId::new();
        let mut closed = item(&id, "", false);
        if let ProviderEvent::TurnItemUpdate { status, text, .. } = &mut closed {
            *status = TurnItemStatus::Completed;
            *text = None;
        }
        tx.try_send(closed).unwrap();
        let (merged, _) = coalesce(item(&id, "last words", true), &mut rx);
        assert!(matches!(
            merged,
            ProviderEvent::TurnItemUpdate {
                ref text,
                status: TurnItemStatus::Completed,
                append_text: true,
                ..
            } if text.as_deref() == Some("last words")
        ));
    }

    #[test]
    fn a_replacement_followed_by_appends_keeps_replace_semantics() {
        let (tx, mut rx) = mpsc::channel(16);
        let id = TurnItemId::new();
        tx.try_send(item(&id, "+more", true)).unwrap();
        let (merged, next) = coalesce(item(&id, "base", false), &mut rx);
        assert!(next.is_some(), "append after replace must not merge");
        assert!(matches!(
            merged,
            ProviderEvent::TurnItemUpdate { ref text, append_text: false, .. } if text.as_deref() == Some("base")
        ));
    }

    #[test]
    fn queued_usage_reports_collapse_to_the_latest() {
        use meridian_core::domain::ContextUsage;

        let usage = |used| ProviderEvent::ContextUsage {
            thread_id: ThreadId::parse("thr_test").unwrap(),
            run_id: RunId::parse("run_test").unwrap(),
            usage: ContextUsage::new(used, Some(100)),
        };
        let (tx, mut rx) = mpsc::channel(16);
        tx.try_send(usage(2)).unwrap();
        tx.try_send(usage(3)).unwrap();
        tx.try_send(delta(&MessageId::new(), "x")).unwrap();
        let (merged, next) = coalesce(usage(1), &mut rx);
        assert_eq!(merged, usage(3));
        assert!(matches!(next, Some(ProviderEvent::AssistantDelta { .. })));
    }
}
