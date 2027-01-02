use super::AcpProvider;
use super::config::{Discovery, Setting};
use super::grok;
use super::launch::{OPEN_WAIT, SETTING_WAIT, failure};
use super::settings::{select_model, settle};
use super::wire::content_text;
use crate::ProviderError;
use crate::request::IsolatedPrompt;
use meridian_acp::{AcpClientEvent, JsonRpcError};
use serde_json::{Value, json};
use tokio::sync::mpsc;

impl AcpProvider {
    pub(super) async fn run_isolated_prompt(
        &self,
        request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        let profile = self.profile();
        let Some(plan_mode) = profile.catalog().plan_mode() else {
            return Ok(None);
        };
        let directory = tempfile::Builder::new()
            .prefix("meridian-prompt-")
            .tempdir()
            .map_err(|error| {
                ProviderError::Runtime(format!("isolated prompt workspace failed: {error}"))
            })?;
        let cwd = directory.path().to_string_lossy().into_owned();
        let mut connection = profile.connect(&cwd).await?;
        let (events_tx, mut events) = mpsc::unbounded_channel();
        *connection.sink.lock().expect("ACP sink mutex poisoned") = Some(events_tx);
        let client = connection.client.clone();
        let live = connection.live.clone();
        let stderr = connection.stderr.clone();
        let agent_name = profile.config.instance_id.clone();
        let failure = |context: &str, error: &dyn std::fmt::Display| {
            failure(&agent_name, &stderr, context, error)
        };
        let meta = connection.meta(Value::Null);
        let grok = connection.grok.clone();
        let mut opened = None;
        let result = async {
            let mut created = tokio::time::timeout(OPEN_WAIT, client.session_new(&cwd, json!([]), meta))
                .await
                .map_err(|_| failure("isolated prompt session/new failed", &"timed out"))?
                .map_err(|error| failure("isolated prompt session/new failed", &error))?;
            if let Some(grok) = &grok {
                grok.session_opened(&mut created.result);
            }
            let session_id = created.session_id;
            opened = Some(session_id.clone());
            live.update(&session_id, |discovery| {
                discovery.apply_session(&created.result, created.seq)
            });
            let wanted_model = profile
                .fixed_model
                .as_ref()
                .map(|fixed| fixed.model.id.as_str())
                .or(request.thread.model_selection.model.as_deref());
            if wanted_model.is_some() {
                live.wait_until(
                    &session_id,
                    tokio::time::Instant::now() + SETTING_WAIT,
                    Discovery::has_models,
                )
                .await;
            }
            settle(&live, &session_id).await;
            let discovery = live.get(&session_id);
            if let Some(model) = wanted_model
                && discovery.current_model().as_deref() != Some(model)
                && discovery.offers_model(model)
            {
                select_model(&client, &live, &session_id, model)
                    .await
                    .map_err(|error| failure("isolated prompt model switch failed", &error))?;
            }
            let discovery = live.get(&session_id);
            let mode_result = match discovery.mode_setting() {
                Setting::Config(config_id) => {
                    client
                        .set_config_option(&session_id, config_id, json!(plan_mode))
                        .await
                }
                _ => client.set_mode(&session_id, &plan_mode).await,
            };
            mode_result.map_err(|error| failure("isolated prompt plan mode failed", &error))?;
            if let Some(control) = discovery.reasoning() {
                let cheap = ["low", "minimal", "false"]
                    .into_iter()
                    .find(|wanted| control.offers(wanted));
                if let Some(cheap) = cheap {
                    live.update(&session_id, |discovery| {
                        discovery.chosen = true;
                        false
                    });
                    let _ = client
                        .set_config_option(&session_id, &control.id, control.wire_value(cheap))
                        .await;
                }
            }
            let prompt = json!([{ "type": "text", "text": request.prompt }]);
            if grok.is_some() {
                grok::require_approvals(&client)
                    .await
                    .map_err(|error| failure("isolated prompt approvals failed", &error))?;
            }
            let pending = client
                .start_ordered_prompt(&session_id, prompt)
                .await
                .map_err(|error| failure("isolated prompt session/prompt failed", &error))?;
            let response = pending.response();
            tokio::pin!(response);
            let mut output = String::new();
            let mut cancel_sent = false;
            loop {
                tokio::select! {
                    biased;
                    event = events.recv() => {
                        let Some(event) = event else {
                            return Err(failure("isolated prompt agent transport closed", &"event stream ended"));
                        };
                        match event {
                            AcpClientEvent::Notification { method, params, .. }
                                if method == "session/update" =>
                            {
                                if params.get("sessionId").and_then(Value::as_str)
                                    == Some(session_id.as_str())
                                {
                                    let update = params.get("update").cloned().unwrap_or(Value::Null);
                                    if update.get("sessionUpdate").and_then(Value::as_str)
                                        == Some("agent_message_chunk")
                                        && let Some(text) = content_text(update.get("content"))
                                    {
                                        output.push_str(&text);
                                        if !cancel_sent
                                            && request.limit.reached(&output)
                                        {
                                            cancel_sent = true;
                                            let _ = client.cancel(&session_id).await;
                                        }
                                    }
                                }
                            }
                            AcpClientEvent::Request { id, method, .. } => {
                                let _ = client.respond_error(id, JsonRpcError {
                                    code: -32603,
                                    message: format!("isolated prompts cannot use {method}"),
                                    data: None,
                                }).await;
                            }
                            AcpClientEvent::Closed { reason } => {
                                return Err(failure("isolated prompt agent transport closed", &reason));
                            }
                            AcpClientEvent::Malformed { .. } | AcpClientEvent::Notification { .. } => {}
                        }
                    }
                    result = &mut response => {
                        let result = result.map_err(|error| failure("isolated prompt session/prompt failed", &error))?;
                        let reason = result.get("stopReason").and_then(Value::as_str).unwrap_or("");
                        let text = output.trim().to_owned();
                        return if text.is_empty() {
                            if reason == "cancelled" {
                                Ok(None)
                            } else {
                                Err(failure("isolated prompt returned no text", &reason))
                            }
                        } else {
                            Ok(Some(text))
                        };
                    }
                }
            }
        }
        .await;
        if let (Some(_), Some(session_id)) = (&connection.grok, &opened) {
            grok::delete_session(&connection.client, session_id, &cwd).await;
        }
        let _ = connection.child.kill().await;
        result
    }
}
