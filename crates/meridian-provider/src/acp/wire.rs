//! Translation between ACP wire values and Meridian's types.

use meridian_acp::JsonRpcError;
use meridian_core::domain::{PermissionDecision, TurnItemStatus};
use meridian_core::orchestration::TerminalRunStatus;
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};

pub(super) fn stop_status(
    stop_reason: Option<&str>,
    interrupted: bool,
) -> (TerminalRunStatus, Option<String>) {
    match stop_reason.unwrap_or("end_turn") {
        "end_turn" => (TerminalRunStatus::Completed, None),
        "cancelled" if interrupted => (TerminalRunStatus::Interrupted, None),
        "cancelled" => (TerminalRunStatus::Cancelled, None),
        "max_tokens" => (
            TerminalRunStatus::Failed,
            Some("agent stopped: token limit reached".to_owned()),
        ),
        "max_turn_requests" => (
            TerminalRunStatus::Failed,
            Some("agent stopped: turn request limit reached".to_owned()),
        ),
        "refusal" => (
            TerminalRunStatus::Failed,
            Some("agent refused to continue".to_owned()),
        ),
        other => (
            TerminalRunStatus::Failed,
            Some(format!("agent stopped with unknown reason: {other}")),
        ),
    }
}

pub(super) fn tool_status(status: Option<&str>) -> TurnItemStatus {
    match status {
        Some("pending") => TurnItemStatus::Pending,
        Some("completed") => TurnItemStatus::Completed,
        Some("failed") => TurnItemStatus::Failed,
        Some("cancelled") => TurnItemStatus::Cancelled,
        _ => TurnItemStatus::Streaming,
    }
}

pub(super) fn content_text(content: Option<&Value>) -> Option<String> {
    let content = content?;
    match content.get("type").and_then(Value::as_str) {
        Some("text") => content
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_owned),
        Some("resource_link") => content
            .get("uri")
            .and_then(Value::as_str)
            .map(|uri| format!("[{uri}]")),
        _ => None,
    }
}

pub(super) fn tool_text(content: Option<&Value>) -> Option<String> {
    let blocks = content?.as_array()?;
    let text = blocks
        .iter()
        .filter_map(|block| match block.get("type").and_then(Value::as_str) {
            Some("content") => content_text(block.get("content")),
            Some("diff") => block
                .get("path")
                .and_then(Value::as_str)
                .map(|path| format!("Edited {path}")),
            Some("terminal") => Some("Terminal output".to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(text)
}

pub(super) fn plan_text(entries: &Value) -> String {
    entries
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .map(|entry| {
                    let mark = match entry.get("status").and_then(Value::as_str) {
                        Some("completed") => "[x]",
                        Some("in_progress") => "[~]",
                        _ => "[ ]",
                    };
                    let content = entry.get("content").and_then(Value::as_str).unwrap_or("");
                    format!("{mark} {content}")
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

pub(super) fn auth_hint(init: &Value) -> String {
    let methods = init
        .get("authMethods")
        .and_then(Value::as_array)
        .map(|methods| {
            methods
                .iter()
                .filter_map(|method| {
                    method
                        .get("description")
                        .or_else(|| method.get("name"))
                        .and_then(Value::as_str)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if methods.is_empty() {
        String::new()
    } else {
        format!(" (if the agent needs sign-in: {})", methods.join("; "))
    }
}

pub(super) fn last_lines(text: &str, count: usize) -> String {
    let lines = text.lines().collect::<Vec<_>>();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

pub(super) fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            other => normalized.push(other),
        }
    }
    normalized
}

pub(super) fn invalid_params(message: &str) -> JsonRpcError {
    JsonRpcError {
        code: -32602,
        message: message.to_owned(),
        data: None,
    }
}

pub(super) fn io_error(error: std::io::Error) -> JsonRpcError {
    JsonRpcError {
        code: -32603,
        message: error.to_string(),
        data: None,
    }
}

pub(super) fn permission_response(decision: &PermissionDecision, params: &Value) -> Value {
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let preferred: &[&str] = match decision {
        PermissionDecision::Cancel => return json!({"outcome":{"outcome":"cancelled"}}),
        PermissionDecision::Accept => &["allow_once", "allow_always"],
        PermissionDecision::AcceptForSession | PermissionDecision::AcceptAlways => {
            &["allow_always", "allow_once"]
        }
        PermissionDecision::Decline => &["reject_once", "reject_always"],
    };
    let selected = preferred.iter().find_map(|wanted| {
        options
            .iter()
            .find(|option| option.get("kind").and_then(Value::as_str) == Some(wanted))
    });
    match selected
        .and_then(|option| option.get("optionId"))
        .and_then(Value::as_str)
    {
        Some(option_id) => json!({"outcome":{"outcome":"selected","optionId":option_id}}),
        None => json!({"outcome":{"outcome":"cancelled"}}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decline_never_falls_back_to_an_allow_option() {
        let params = json!({"options":[{"optionId":"allow","kind":"allow_once"}]});
        assert_eq!(
            permission_response(&PermissionDecision::Decline, &params),
            json!({"outcome":{"outcome":"cancelled"}})
        );
    }
}
