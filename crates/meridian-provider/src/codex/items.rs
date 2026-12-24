//! Summaries of Codex tool items: the title, text and payload a timeline
//! row shows. Output and diffs are cut so the event log stays bounded.

use meridian_core::domain::TurnItemStatus;
use serde_json::{Map, Value, json};

/// Command output and tool results are summarized, not streamed, so the
/// event log stays bounded no matter how much a command prints.
const OUTPUT_TAIL_BYTES: usize = 8 * 1024;
const DIFF_BYTES: usize = 64 * 1024;

pub(super) struct ToolSummary {
    pub title: String,
    pub text: Option<String>,
    pub status: TurnItemStatus,
    pub payload: Value,
}

impl ToolSummary {
    pub(super) fn from_item(kind: &str, item: &Value, completed: bool) -> Self {
        let status = match item.get("status").and_then(Value::as_str) {
            Some("inProgress") => TurnItemStatus::Streaming,
            Some("completed") => TurnItemStatus::Completed,
            Some("failed") => TurnItemStatus::Failed,
            Some("declined" | "interrupted") => TurnItemStatus::Cancelled,
            _ if completed => TurnItemStatus::Completed,
            _ => TurnItemStatus::Streaming,
        };
        let str_field = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or("");
        let pick = |keys: &[&str]| {
            let mut fields = Map::new();
            for key in keys {
                if let Some(value) = item.get(*key).filter(|value| !value.is_null()) {
                    fields.insert((*key).to_owned(), value.clone());
                }
            }
            fields
        };
        let (title, text, mut payload, tool_kind) = match kind {
            "commandExecution" => (
                str_field("command").to_owned(),
                item.get("aggregatedOutput")
                    .and_then(Value::as_str)
                    .filter(|output| !output.is_empty())
                    .map(|output| tail(output, OUTPUT_TAIL_BYTES)),
                pick(&["command", "cwd", "exitCode", "durationMs", "commandActions"]),
                "execute",
            ),
            "fileChange" => {
                let changes = item
                    .get("changes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(file_change)
                    .collect::<Vec<_>>();
                let paths = changes
                    .iter()
                    .filter_map(|change| change["path"].as_str())
                    .collect::<Vec<_>>();
                let title = if paths.is_empty() {
                    "Edit files".to_owned()
                } else {
                    format!("Edit {}", paths.join(", "))
                };
                let mut fields = Map::new();
                fields.insert("changes".to_owned(), Value::Array(changes));
                (title, None, fields, "edit")
            }
            "mcpToolCall" => {
                let text = item
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        let blocks = item.pointer("/result/content")?.as_array()?;
                        let text = blocks
                            .iter()
                            .filter_map(|block| block.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n");
                        (!text.is_empty()).then_some(text)
                    })
                    .map(|text| head(&text, OUTPUT_TAIL_BYTES));
                (
                    format!("{}: {}", str_field("server"), str_field("tool")),
                    text,
                    pick(&["server", "tool", "arguments", "durationMs"]),
                    "other",
                )
            }
            "dynamicToolCall" => (
                str_field("tool").to_owned(),
                None,
                pick(&["tool", "arguments", "durationMs", "success"]),
                "other",
            ),
            "webSearch" => (
                format!("Search the web: {}", str_field("query")),
                None,
                pick(&["query"]),
                "fetch",
            ),
            "imageView" => (
                format!("View {}", str_field("path")),
                None,
                pick(&["path"]),
                "read",
            ),
            "collabAgentToolCall" => {
                let prompt = item
                    .get("prompt")
                    .and_then(Value::as_str)
                    .map(|prompt| head(prompt, OUTPUT_TAIL_BYTES));
                let mut details = pick(&["tool", "model", "receiverThreadIds"]);
                let title = match str_field("tool") {
                    "sendInput" | "sendMessage" => "Message agent",
                    "resumeAgent" => "Resume agent",
                    "wait" => "Wait for agents",
                    "closeAgent" => "Close agent",
                    "followupTask" => "Give agent another task",
                    "interruptAgent" => "Interrupt agent",
                    "listAgents" => "List agents",
                    _ => "Delegate to agent",
                };
                if prompt.is_some() {
                    // What the agent is asked to do, not what the call gave.
                    details.insert("textIsBrief".to_owned(), json!(true));
                }
                if str_field("tool") == "spawnAgent" {
                    details.insert("launchesAgent".to_owned(), json!(true));
                }
                (title.to_owned(), prompt, details, "other")
            }
            "subAgentActivity" => {
                // An agent path reads like "/root/reviewer".
                let name = str_field("agentPath").rsplit('/').next();
                let name = name.filter(|name| !name.is_empty()).unwrap_or("agent");
                let verb = match str_field("kind") {
                    "interacted" => "Message",
                    _ => "Delegate to",
                };
                (
                    format!("{verb} {name}"),
                    None,
                    pick(&["agentPath", "agentThreadId"]),
                    "other",
                )
            }
            other => (title_case(other), None, Map::new(), "other"),
        };
        payload.insert("kind".to_owned(), json!(tool_kind));
        payload.insert("codexType".to_owned(), json!(kind));
        Self {
            title,
            text,
            status,
            payload: Value::Object(payload),
        }
    }
}

/// One file of a Codex patch: its path, kind, cut diff, and the destination
/// of an update that also renames it.
fn file_change(change: &Value) -> Value {
    let mut entry = json!({
        "path": change.get("path").cloned().unwrap_or(Value::Null),
        "kind": change.pointer("/kind/type").cloned().unwrap_or(Value::Null),
        "diff": head(change.get("diff").and_then(Value::as_str).unwrap_or(""), DIFF_BYTES),
    });
    if let Some(to) = change
        .pointer("/kind/move_path")
        .or_else(|| change.pointer("/kind/movePath"))
        .filter(|to| to.is_string())
    {
        entry["movePath"] = to.clone();
    }
    entry
}

fn title_case(kind: &str) -> String {
    let mut title = String::with_capacity(kind.len() + 4);
    for (index, ch) in kind.chars().enumerate() {
        if index == 0 {
            title.extend(ch.to_uppercase());
        } else if ch.is_uppercase() {
            title.push(' ');
            title.extend(ch.to_lowercase());
        } else {
            title.push(ch);
        }
    }
    title
}

fn head(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… truncated", &text[..end])
}

fn tail(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("… truncated\n{}", &text[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_truncation_respects_char_boundaries() {
        let text = "é".repeat(10);
        assert!(tail(&text, 5).ends_with("éé"));
        assert!(head(&text, 5).starts_with("éé"));
        assert_eq!(title_case("imageGeneration"), "Image generation");
    }

    #[test]
    fn calls_to_agents_tell_a_brief_from_a_result() {
        let call = |tool: &str, prompt: Value| {
            let item = json!({"type": "collabAgentToolCall", "tool": tool, "prompt": prompt});
            let call = ToolSummary::from_item("collabAgentToolCall", &item, true);
            let flag = |name: &str| call.payload[name] == true;
            (
                call.text.clone(),
                flag("textIsBrief"),
                flag("launchesAgent"),
            )
        };
        let brief = Some("Read it".to_owned());
        assert_eq!(
            call("spawnAgent", json!("Read it")),
            (brief.clone(), true, true)
        );
        assert_eq!(call("sendInput", json!("Read it")), (brief, true, false));
        assert_eq!(call("spawnAgent", Value::Null), (None, false, true));
        assert_eq!(call("wait", Value::Null), (None, false, false));
    }

    #[test]
    fn calls_to_agents_are_named_after_what_they_do() {
        for (tool, title) in [
            ("spawnAgent", "Delegate to agent"),
            ("sendInput", "Message agent"),
            ("sendMessage", "Message agent"),
            ("followupTask", "Give agent another task"),
            ("interruptAgent", "Interrupt agent"),
            ("listAgents", "List agents"),
        ] {
            let item = json!({"type": "collabAgentToolCall", "tool": tool, "status": "completed"});
            let call = ToolSummary::from_item("collabAgentToolCall", &item, true);
            assert_eq!(
                (call.title.as_str(), call.status),
                (title, TurnItemStatus::Completed)
            );
        }
        let item = json!({"tool": "wait", "status": "interrupted"});
        let call = ToolSummary::from_item("collabAgentToolCall", &item, true);
        assert_eq!(call.status, TurnItemStatus::Cancelled);
    }

    #[test]
    fn file_changes_keep_kind_and_rename_destination() {
        // Codex 0.177's PatchChangeKind: add, delete, or update with move_path.
        let item = json!({"type": "fileChange", "id": "p", "status": "completed", "changes": [
            {"path": "/w/new.rs", "kind": {"type": "add"}, "diff": "fn a() {}\n"},
            {"path": "/w/gone.rs", "kind": {"type": "delete"}, "diff": "fn b() {}\n"},
            {"path": "/w/old.rs", "kind": {"type": "update", "move_path": "/w/moved.rs"}, "diff": "@@ -1 +1 @@\n-a\n+b\n"},
            {"path": "/w/same.rs", "kind": {"type": "update", "move_path": null}, "diff": "@@ -1 +1 @@\n-a\n+b\n"},
        ]});
        let summary = ToolSummary::from_item("fileChange", &item, true);
        let changes = summary.payload["changes"].as_array().unwrap();
        let kinds = changes
            .iter()
            .map(|change| change["kind"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [Some("add"), Some("delete"), Some("update"), Some("update")]
        );
        assert_eq!(changes[2]["movePath"], "/w/moved.rs");
        assert!(changes[3].get("movePath").is_none());
        assert_eq!(
            summary.title,
            "Edit /w/new.rs, /w/gone.rs, /w/old.rs, /w/same.rs"
        );
        assert_eq!(summary.status, TurnItemStatus::Completed);
    }
}
