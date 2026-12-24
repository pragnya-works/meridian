//! Requests Codex makes of the user, and how each one is answered.

use super::CodexTurn;
use crate::user_input::{Reply as InputReply, codex_form};
use crate::{PermissionRequest, ProviderError, ProviderEvent, auto_approves};
use meridian_acp::JsonRpcError;
use meridian_core::domain::{PermissionDecision, ProviderRequestKind};
use meridian_core::ids::RuntimeRequestId;
use serde_json::{Map, Value, json};

impl CodexTurn {
    pub(super) async fn on_request(
        &mut self,
        id: Value,
        method: &str,
        params: Value,
    ) -> Result<(), ProviderError> {
        let sub_agent = self.asking_sub_agent(&params).await?;
        let (stream, turn_id) = self.thread_of(sub_agent.as_deref());
        let parent_item_id = stream.launch().cloned();
        let (kind, reply, prompt) = match method {
            "item/commandExecution/requestApproval" => (
                ProviderRequestKind::Command,
                Reply::Decision,
                command_prompt(params.get("command"), &params),
            ),
            "execCommandApproval" => (
                ProviderRequestKind::Command,
                Reply::Review,
                command_prompt(params.get("command"), &params),
            ),
            "item/fileChange/requestApproval" => {
                let paths = stream.file_change_paths(&params);
                (
                    ProviderRequestKind::FileChange,
                    Reply::Decision,
                    change_prompt(&paths, &params),
                )
            }
            "applyPatchApproval" => {
                let paths: Vec<String> = params
                    .get("fileChanges")
                    .and_then(Value::as_object)
                    .map(|changes| changes.keys().cloned().collect())
                    .unwrap_or_default();
                (
                    ProviderRequestKind::FileChange,
                    Reply::Review,
                    change_prompt(&paths, &params),
                )
            }
            "item/permissions/requestApproval" => (
                ProviderRequestKind::Permission,
                Reply::Permissions,
                params
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("Grant additional sandbox permissions")
                    .to_owned(),
            ),
            "mcpServer/elicitation/request" => (
                ProviderRequestKind::McpElicitation,
                Reply::Elicitation,
                format!(
                    "{}: {}",
                    params
                        .get("serverName")
                        .and_then(Value::as_str)
                        .unwrap_or("MCP server"),
                    params.get("message").and_then(Value::as_str).unwrap_or("")
                ),
            ),
            "item/tool/requestUserInput" => {
                let matches_turn =
                    turn_id.is_none_or(|turn| params["turnId"].as_str() == Some(turn));
                let form = matches_turn.then(|| codex_form(&params)).flatten();
                return self
                    .input
                    .open(
                        &self.thread.server.client,
                        id,
                        parent_item_id,
                        form,
                        InputReply::Codex,
                        params["autoResolutionMs"].as_u64(),
                    )
                    .await
                    .map(|_| ());
            }
            "item/tool/call" => {
                let result = json!({
                    "success": false,
                    "contentItems": [{
                        "type": "inputText",
                        "text": "Meridian does not provide dynamic tools",
                    }],
                });
                return self.respond(id, result).await;
            }
            _ => {
                let error = JsonRpcError {
                    code: -32601,
                    message: format!("method not supported by Meridian: {method}"),
                    data: None,
                };
                return self
                    .thread
                    .server
                    .client
                    .respond_error(id, error)
                    .await
                    .map_err(|error| {
                        self.thread
                            .server
                            .failure("failed to answer codex request", error)
                    });
            }
        };

        if auto_approves(&self.runtime_mode, &kind) {
            let response = reply.response(&PermissionDecision::Accept, &params);
            return self.respond(id, response).await;
        }

        let mut payload = params.clone();
        if let (Some(fields), Some(changes)) = (
            payload.as_object_mut(),
            stream
                .tracked_payload(&params)
                .and_then(|payload| payload.get("changes").cloned()),
        ) {
            fields.insert("changes".to_owned(), changes);
        }
        let request_id = RuntimeRequestId::new();
        self.emit(ProviderEvent::PermissionRequested {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            request_id: request_id.clone(),
            parent_item_id,
            kind: kind.clone(),
            prompt: prompt.clone(),
            payload: Some(payload.clone()),
        })
        .await?;

        // Approval can take minutes; answer it off the event loop so other
        // turn activity keeps streaming meanwhile.
        let handler = self.permission_handler.clone();
        let client = self.thread.server.client.clone();
        let mut cancel = self.cancel.clone();
        let permission = PermissionRequest {
            request_id,
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            kind,
            prompt,
            payload: Some(payload),
        };
        tokio::spawn(async move {
            let decision = tokio::select! {
                decision = handler.request_permission(permission) => {
                    decision.unwrap_or(PermissionDecision::Cancel)
                }
                _ = cancel.wait_for(|cancelled| *cancelled) => PermissionDecision::Cancel,
            };
            if let Err(error) = client.respond(id, reply.response(&decision, &params)).await {
                tracing::warn!(%error, "failed to answer codex approval request");
            }
        });
        Ok(())
    }

    async fn respond(&self, id: Value, result: Value) -> Result<(), ProviderError> {
        self.thread
            .server
            .client
            .respond(id, result)
            .await
            .map_err(|error| {
                self.thread
                    .server
                    .failure("failed to answer codex request", error)
            })
    }
}

/// How an approval decision is encoded for each Codex request family.
#[derive(Clone, Copy)]
enum Reply {
    /// v2 `item/*/requestApproval`.
    Decision,
    /// Legacy `execCommandApproval` / `applyPatchApproval`.
    Review,
    Permissions,
    Elicitation,
}

impl Reply {
    fn response(self, decision: &PermissionDecision, params: &Value) -> Value {
        let accepted = matches!(
            decision,
            PermissionDecision::Accept
                | PermissionDecision::AcceptForSession
                | PermissionDecision::AcceptAlways
        );
        let for_session = matches!(
            decision,
            PermissionDecision::AcceptForSession | PermissionDecision::AcceptAlways
        );
        match self {
            Self::Decision => json!({ "decision": match decision {
                PermissionDecision::Accept => "accept",
                PermissionDecision::AcceptForSession | PermissionDecision::AcceptAlways => "acceptForSession",
                PermissionDecision::Decline => "decline",
                PermissionDecision::Cancel => "cancel",
            }}),
            Self::Review => json!({ "decision": match decision {
                PermissionDecision::Accept => "approved",
                PermissionDecision::AcceptForSession | PermissionDecision::AcceptAlways => "approved_for_session",
                PermissionDecision::Decline => "denied",
                PermissionDecision::Cancel => "abort",
            }}),
            Self::Permissions if accepted => json!({
                "permissions": params.get("permissions").cloned().unwrap_or(json!({})),
                "scope": if for_session { "session" } else { "turn" },
            }),
            Self::Permissions => json!({ "permissions": {} }),
            Self::Elicitation => match decision {
                PermissionDecision::Cancel => json!({ "action": "cancel" }),
                PermissionDecision::Decline => json!({ "action": "decline" }),
                _ => elicitation_accept(params),
            },
        }
    }
}

/// Accepts an elicitation with the schema's defaults. Forms that need input
/// Meridian cannot collect yet are declined rather than answered with
/// invented values.
fn elicitation_accept(params: &Value) -> Value {
    if params.get("mode").and_then(Value::as_str) == Some("url") {
        return json!({ "action": "accept" });
    }
    let schema = params.get("requestedSchema").unwrap_or(&Value::Null);
    let required = schema
        .get("required")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut content = Map::new();
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, property) in properties {
            if let Some(default) = property.get("default").filter(|value| !value.is_null()) {
                content.insert(name.clone(), default.clone());
            }
        }
    }
    let missing = required
        .iter()
        .filter_map(Value::as_str)
        .any(|name| !content.contains_key(name));
    if missing {
        json!({ "action": "decline" })
    } else {
        json!({ "action": "accept", "content": content })
    }
}

fn command_prompt(command: Option<&Value>, params: &Value) -> String {
    let command = match command {
        Some(Value::String(command)) => command.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    };
    let base = if command.is_empty() {
        "Run a command".to_owned()
    } else {
        format!("Run `{command}`")
    };
    with_reason(base, params)
}

fn change_prompt(paths: &[String], params: &Value) -> String {
    let base = if paths.is_empty() {
        "Apply file changes".to_owned()
    } else {
        format!("Apply changes to {}", paths.join(", "))
    };
    with_reason(base, params)
}

fn with_reason(base: String, params: &Value) -> String {
    match params.get("reason").and_then(Value::as_str) {
        Some(reason) if !reason.is_empty() => format!("{base}: {reason}"),
        _ => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_map_to_each_codex_reply_family() {
        let params = json!({});
        let cases = [
            (
                Reply::Decision,
                PermissionDecision::AcceptAlways,
                json!({"decision":"acceptForSession"}),
            ),
            (
                Reply::Decision,
                PermissionDecision::Cancel,
                json!({"decision":"cancel"}),
            ),
            (
                Reply::Review,
                PermissionDecision::Accept,
                json!({"decision":"approved"}),
            ),
            (
                Reply::Review,
                PermissionDecision::Decline,
                json!({"decision":"denied"}),
            ),
        ];
        for (reply, decision, expected) in cases {
            assert_eq!(reply.response(&decision, &params), expected);
        }
    }

    #[test]
    fn permission_grants_echo_the_request_and_declines_grant_nothing() {
        let params = json!({"permissions":{"network":{"enabled":true}}});
        assert_eq!(
            Reply::Permissions.response(&PermissionDecision::AcceptForSession, &params),
            json!({"permissions":{"network":{"enabled":true}},"scope":"session"})
        );
        assert_eq!(
            Reply::Permissions.response(&PermissionDecision::Decline, &params),
            json!({"permissions":{}})
        );
    }

    #[test]
    fn elicitations_accept_only_with_complete_defaults() {
        let filled = json!({"mode":"form","requestedSchema":{
            "type":"object","required":["confirm"],
            "properties":{"confirm":{"type":"boolean","default":true}}
        }});
        assert_eq!(
            Reply::Elicitation.response(&PermissionDecision::Accept, &filled),
            json!({"action":"accept","content":{"confirm":true}})
        );
        let needs_input = json!({"mode":"form","requestedSchema":{
            "type":"object","required":["name"],"properties":{"name":{"type":"string"}}
        }});
        assert_eq!(
            Reply::Elicitation.response(&PermissionDecision::Accept, &needs_input),
            json!({"action":"decline"})
        );
    }
}
