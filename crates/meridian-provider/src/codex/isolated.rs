use super::CodexProvider;
use super::app_server::AppServer;
use crate::ProviderError;
use crate::driver::ProviderDriver;
use crate::request::IsolatedPrompt;
use meridian_acp::{AcpClientEvent, JsonRpcError};
use serde_json::{Value, json};
use std::sync::Arc;

struct PromptGuard {
    pub(super) server: Arc<AppServer>,
    pub(super) codex_id: String,
    pub(super) turn_id: Arc<std::sync::Mutex<Option<String>>>,
    pub(super) active: std::sync::atomic::AtomicBool,
}

impl PromptGuard {
    pub(super) fn finish(&self) {
        self.active
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Drop for PromptGuard {
    fn drop(&mut self) {
        self.server.router.close(&self.codex_id);
        let turn_id = self
            .turn_id
            .lock()
            .expect("codex prompt turn mutex poisoned")
            .clone();
        if self.active.load(std::sync::atomic::Ordering::SeqCst)
            && let Some(turn_id) = turn_id
        {
            let client = self.server.client.clone();
            let thread_id = self.codex_id.clone();
            tokio::spawn(async move {
                let _ = client
                    .request(
                        "turn/interrupt",
                        json!({ "threadId": thread_id, "turnId": turn_id }),
                    )
                    .await;
            });
        }
        let client = self.server.client.clone();
        let thread_id = self.codex_id.clone();
        tokio::spawn(async move {
            let _ = client
                .request("thread/unsubscribe", json!({ "threadId": thread_id }))
                .await;
        });
    }
}

impl CodexProvider {
    pub(super) async fn run_isolated_prompt(
        &self,
        request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        let server = self.server().await?;
        let directory = tempfile::Builder::new()
            .prefix("meridian-prompt-")
            .tempdir()
            .map_err(|error| {
                ProviderError::Runtime(format!("isolated prompt workspace failed: {error}"))
            })?;
        let cwd = directory.path().to_string_lossy().into_owned();
        let mut settings = json!({
            "cwd": cwd,
            "approvalPolicy": "never",
            "sandbox": "read-only",
            "ephemeral": true,
        });
        if let Some(model) = request.thread.model_selection.model.as_deref() {
            settings["model"] = json!(model);
        }
        let created = server
            .client
            .request("thread/start", settings)
            .await
            .map_err(|error| server.failure("isolated prompt thread/start failed", error))?;
        let codex_id = created
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                server.failure("isolated prompt thread/start failed", "missing thread.id")
            })?;
        let mut inbox = server.router.open(&codex_id);
        let turn_id = Arc::new(std::sync::Mutex::new(None));
        let guard = PromptGuard {
            server: server.clone(),
            codex_id: codex_id.clone(),
            turn_id: turn_id.clone(),
            active: std::sync::atomic::AtomicBool::new(true),
        };
        let mut params = json!({
            "threadId": codex_id,
            "input": [{
                "type": "text",
                "text": request.prompt,
                "text_elements": [],
            }],
            "cwd": cwd,
            "approvalPolicy": "never",
            "sandboxPolicy": { "type": "readOnly" },
        });
        if let Some(model) = request.thread.model_selection.model.as_deref() {
            params["model"] = json!(model);
        }
        let selection = &request.thread.model_selection;
        if let Ok(models) = self.list_models(&cwd).await {
            let model = selection
                .model
                .as_ref()
                .and_then(|selected| models.iter().find(|model| &model.id == selected))
                .or_else(|| models.iter().find(|model| model.is_default));
            if model.is_some_and(|model| {
                model
                    .reasoning_efforts
                    .iter()
                    .any(|option| option.id == "low")
            }) {
                params["effort"] = json!("low");
            }
        }
        let start = server.client.request("turn/start", params);
        tokio::pin!(start);
        let mut start_answered = false;
        let mut streamed = String::new();
        let mut completed_text = String::new();
        let mut cancel_sent = false;
        let outcome: Result<Option<String>, ProviderError> = loop {
            tokio::select! {
                biased;
                event = inbox.recv() => {
                    let Some(event) = event else {
                        break Err(server.failure("isolated prompt turn route closed", "app-server stopped"));
                    };
                    match event {
                        AcpClientEvent::Notification { method, params, .. } => {
                            let event_turn = params.get("turnId").and_then(Value::as_str).map(str::to_owned);
                            let known_turn = turn_id.lock().expect("codex prompt turn mutex poisoned").clone();
                            if event_turn.is_some() && known_turn.is_some() && event_turn != known_turn {
                                continue;
                            }
                            match method.as_str() {
                                "turn/started" => {
                                    if let Some(id) = params.pointer("/turn/id").and_then(Value::as_str) {
                                        *turn_id.lock().expect("codex prompt turn mutex poisoned") = Some(id.to_owned());
                                    }
                                }
                                "item/agentMessage/delta" => {
                                    streamed.push_str(params.get("delta").and_then(Value::as_str).unwrap_or(""));
                                    if !cancel_sent
                                        && request.limit.reached(&streamed)
                                    {
                                        cancel_sent = true;
                                        if let Some(id) = turn_id.lock().expect("codex prompt turn mutex poisoned").clone() {
                                            let client = server.client.clone();
                                            let thread_id = guard.codex_id.clone();
                                            tokio::spawn(async move {
                                                let _ = client.request(
                                                    "turn/interrupt",
                                                    json!({ "threadId": thread_id, "turnId": id }),
                                                ).await;
                                            });
                                        }
                                    }
                                }
                                "item/completed" => {
                                    let item = &params["item"];
                                    if item.get("type").and_then(Value::as_str) == Some("agentMessage")
                                        && let Some(text) = item.get("text").and_then(Value::as_str)
                                    {
                                        if !completed_text.is_empty() {
                                            completed_text.push(' ');
                                        }
                                        completed_text.push_str(text);
                                    }
                                }
                                "turn/completed" => {
                                    let turn = &params["turn"];
                                    let status = turn.get("status").and_then(Value::as_str);
                                    if status == Some("completed")
                                        || (status == Some("interrupted") && cancel_sent)
                                    {
                                        let text = if completed_text.trim().is_empty() {
                                            streamed.trim().to_owned()
                                        } else {
                                            completed_text.trim().to_owned()
                                        };
                                        break Ok((!text.is_empty()).then_some(text));
                                    }
                                    let error = turn
                                        .pointer("/error/message")
                                        .or_else(|| turn.pointer("/error"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("isolated prompt turn did not complete");
                                    break Err(server.failure("isolated prompt turn failed", error));
                                }
                                _ => {}
                            }
                        }
                        AcpClientEvent::Request { id, method, .. } => {
                            let _ = server.client.respond_error(id, JsonRpcError {
                                code: -32603,
                                message: format!("isolated prompts cannot use {method}"),
                                data: None,
                            }).await;
                        }
                        AcpClientEvent::Closed { reason } => {
                            break Err(server.failure("app-server exited during an isolated prompt", reason));
                        }
                        AcpClientEvent::Malformed { .. } => {}
                    }
                }
                result = &mut start, if !start_answered => {
                    start_answered = true;
                    match result {
                        Ok(value) => {
                            if let Some(id) = value.pointer("/turn/id").and_then(Value::as_str) {
                                *turn_id.lock().expect("codex prompt turn mutex poisoned") = Some(id.to_owned());
                            }
                        }
                        Err(error) if server.closed() => {
                            break Err(server.failure("app-server exited during an isolated prompt", error));
                        }
                        Err(error) => break Err(server.failure("isolated prompt turn/start failed", error)),
                    }
                }
            }
        };
        if outcome.is_ok() {
            guard.finish();
        }
        outcome
    }
}
