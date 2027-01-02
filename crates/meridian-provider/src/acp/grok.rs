mod permissions;
mod turn;

use crate::ProviderError;
use crate::driver::SteerDelivery;
use meridian_acp::{AcpClient, AcpClientEvent, AcpResult};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

pub(super) const QUESTION: &str = "_x.ai/ask_user_question";
pub(super) const PLAN_APPROVAL: &str = "_x.ai/exit_plan_mode";
pub(super) const DEFAULT_MODE: &str = "default";
pub(super) const REPLY_WAIT: Duration = Duration::from_secs(10);
pub(super) const ENABLE_MESSAGES: (&str, &str) = ("GROK_ACTIVE_AGENT_MESSAGES", "1");
const PLAN_MODE: &str = "plan";
const SUBAGENT_WAKE: &str = "subagent-completed-";
const WAKES: [&str; 4] = [
    SUBAGENT_WAKE,
    "task-completed-",
    "bash-completed-",
    "monitor-completed-",
];
const PRESET_ARGS: [&str; 3] = ["agent", "--no-leader", "stdio"];
const MAX_LATE_BYTES: usize = 64 * 1024;
const MAX_GRANTS: usize = 256;
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub(super) struct Spawned {
    pub id: String,
    pub address: String,
}

#[derive(Default)]
struct State {
    windows: HashMap<String, u64>,
    grants: VecDeque<String>,
    spawned: HashMap<String, Spawned>,
    late: String,
    listening: bool,
}

pub(super) struct Grok {
    pub(super) closes_sessions: bool,
    state: Mutex<State>,
}

pub(super) fn is_preset_launch(program: &str, args: &[String]) -> bool {
    Path::new(program)
        .file_name()
        .is_some_and(|name| name == "grok")
        && args.iter().map(String::as_str).eq(PRESET_ARGS)
}

pub(super) fn session_meta(mut meta: Value) -> Value {
    if !meta.is_object() {
        meta = json!({});
    }
    for key in ["yoloMode", "autoMode", "clientFsRead", "clientFsWrite"] {
        meta[key] = Value::Bool(false);
    }
    meta
}

pub(super) async fn require_approvals(client: &AcpClient) -> AcpResult<()> {
    client
        .notify(
            "_x.ai/yolo_mode_changed",
            json!({ "yolo_mode": false, "auto_mode": false }),
        )
        .await
}

pub(super) async fn call(client: &AcpClient, method: &str, params: Value) -> Result<Value, String> {
    match tokio::time::timeout(CALL_TIMEOUT, client.request(method, params)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("timed out".to_owned()),
    }
}

pub(super) async fn delete_session(client: &AcpClient, session: &str, cwd: &str) {
    let params = json!({ "sessionId": session, "cwd": cwd });
    if let Err(error) = call(client, "_x.ai/session/delete", params).await {
        tracing::warn!(%error, "could not delete a temporary Grok session");
    }
}

pub(super) async fn cancel_subagent(client: &AcpClient, subagent: &str) -> Result<(), String> {
    let params = json!({ "subagentId": subagent });
    call(client, "_x.ai/subagent/cancel", params)
        .await
        .map(|_| ())
}

pub(super) async fn message_subagent(
    client: &AcpClient,
    parent: &str,
    address: &str,
    prompt: Value,
) -> Result<SteerDelivery, ProviderError> {
    let params = json!({
        "sessionId": parent,
        "agentAddress": address,
        "queue": false,
        "content": [prompt[0]],
    });
    let reply = call(client, "_x.ai/subagent/message", params)
        .await
        .map_err(ProviderError::Unconfirmed)?;
    match reply.pointer("/result/kind").and_then(Value::as_str) {
        Some("accepted") => Ok(SteerDelivery::Accepted),
        Some("not_active" | "rejected" | "unsupported_content" | "channel_closed") => {
            Ok(SteerDelivery::Unavailable)
        }
        other => Err(ProviderError::Unconfirmed(format!(
            "Grok did not confirm the message: {}",
            other.unwrap_or("no reason given")
        ))),
    }
}

pub(super) fn prompt_id(params: &Value) -> Option<&str> {
    params.pointer("/_meta/promptId").and_then(Value::as_str)
}

pub(super) fn is_wake(prompt: &str) -> bool {
    WAKES.iter().any(|wake| prompt.starts_with(wake))
}

impl Grok {
    pub fn detect(init: &Value) -> Option<Self> {
        (init.pointer("/_meta/grokShell") == Some(&Value::Bool(true))).then(|| Self {
            closes_sessions: init
                .pointer("/agentCapabilities/sessionCapabilities/close")
                .is_some_and(Value::is_object),
            state: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn session_opened(&self, result: &mut Value) {
        let models = result
            .pointer("/models/availableModels")
            .and_then(Value::as_array);
        for model in models.into_iter().flatten() {
            let tokens = model
                .pointer("/_meta/totalContextTokens")
                .and_then(Value::as_u64);
            if let (Some(id), Some(tokens)) = (model["modelId"].as_str(), tokens) {
                self.state().windows.insert(id.to_owned(), tokens);
            }
        }
        if result.is_object() && result.get("modes").is_none_or(Value::is_null) {
            result["modes"] = json!({
                "currentModeId": DEFAULT_MODE,
                "availableModes": [
                    { "id": DEFAULT_MODE, "name": "Default" },
                    { "id": PLAN_MODE, "name": "Plan" },
                ],
            });
        }
    }

    pub fn window(&self, model: Option<&str>) -> Option<u64> {
        self.state().windows.get(model?).copied()
    }

    pub fn granted(&self, key: &str) -> bool {
        self.state().grants.iter().any(|granted| granted == key)
    }

    pub fn grant(&self, key: String) {
        let mut state = self.state();
        state.grants.push_back(key);
        if state.grants.len() > MAX_GRANTS {
            state.grants.pop_front();
        }
    }

    pub fn remember_spawned(&self, session: &str, spawned: Spawned) {
        self.state().spawned.insert(session.to_owned(), spawned);
    }

    pub fn spawned(&self, session: &str) -> Option<Spawned> {
        self.state().spawned.get(session).cloned()
    }

    pub fn listen(&self) {
        self.state().listening = true;
    }

    pub fn keep_late(&self, event: &AcpClientEvent) {
        let AcpClientEvent::Notification { method, params, .. } = event else {
            return;
        };
        if method != "session/update"
            || params["update"]["sessionUpdate"] != "agent_message_chunk"
            || !prompt_id(params).is_some_and(is_wake)
        {
            return;
        }
        let Some(text) = params
            .pointer("/update/content/text")
            .and_then(Value::as_str)
        else {
            return;
        };
        let mut state = self.state();
        if !state.listening {
            return;
        }
        state.late.push_str(text);
        if state.late.len() > MAX_LATE_BYTES {
            let mut cut = state.late.len() - MAX_LATE_BYTES;
            while !state.late.is_char_boundary(cut) {
                cut += 1;
            }
            state.late.drain(..cut);
        }
    }

    pub fn take_late(&self) -> Option<String> {
        let late = std::mem::take(&mut self.state().late);
        (!late.is_empty()).then_some(late)
    }
}

#[cfg(test)]
mod tests;
