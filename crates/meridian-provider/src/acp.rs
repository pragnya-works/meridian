//! ACP v2 provider adapter.

use async_trait::async_trait;
use meridian_acp::{AcpClient, AcpClientEvent, spawn_process};
use meridian_core::domain::{
    PermissionDecision, ProviderRequestKind, RuntimeMode, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::process::Child;
use tokio::sync::{Mutex, mpsc};

use crate::{PermissionRequest, ProviderDriver, ProviderError, ProviderEvent, ProviderTurnRequest};

pub struct AcpProviderConfig {
    pub instance_id: String,
    pub program: String,
    pub args: Vec<String>,
    pub mcp_servers: Value,
}

pub struct AcpProvider {
    config: AcpProviderConfig,
    sessions: Mutex<HashMap<String, Arc<AcpSession>>>,
}

struct AcpSession {
    client: AcpClient,
    session_id: String,
    turn_lock: Mutex<()>,
    child: Mutex<Child>,
}

impl AcpProvider {
    pub fn new(config: AcpProviderConfig) -> Self {
        Self {
            config,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    async fn session_for(
        &self,
        request: &ProviderTurnRequest,
    ) -> Result<Arc<AcpSession>, ProviderError> {
        let key = request.thread.id.to_string();
        if let Some(session) = self.sessions.lock().await.get(&key).cloned() {
            return Ok(session);
        }

        let process = spawn_process(
            &self.config.program,
            &self.config.args,
            Some(PathBuf::from(&request.workspace_root)),
        )
        .await
        .map_err(|error| ProviderError::Runtime(format!("failed to spawn ACP agent: {error}")))?;
        let client = process.client;
        client
            .initialize("meridian", env!("CARGO_PKG_VERSION"))
            .await
            .map_err(|error| ProviderError::Runtime(format!("ACP initialize failed: {error}")))?;
        let session_id = client
            .session_new(&request.workspace_root, self.config.mcp_servers.clone())
            .await
            .map_err(|error| ProviderError::Runtime(format!("ACP session/new failed: {error}")))?;
        let session = Arc::new(AcpSession {
            client,
            session_id,
            turn_lock: Mutex::new(()),
            child: Mutex::new(process.child),
        });
        self.sessions.lock().await.insert(key, session.clone());
        Ok(session)
    }
}

#[async_trait]
impl ProviderDriver for AcpProvider {
    fn instance_id(&self) -> &str {
        &self.config.instance_id
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let session = self.session_for(&request).await?;
        let _turn_guard = session.turn_lock.lock().await;
        let mut client_events = session.client.subscribe();
        let thread_id = request.thread.id.clone();
        let run_id = request.run.id.clone();
        let prompt = request.prompt.text.clone();
        let runtime_mode = request.thread.runtime_mode.clone();

        session
            .client
            .prompt_text(&session.session_id, &prompt)
            .await
            .map_err(|error| {
                ProviderError::Runtime(format!("ACP session/prompt failed: {error}"))
            })?;

        let mut assistant_ids = HashMap::<String, MessageId>::new();
        let mut tool_ids = HashMap::<String, TurnItemId>::new();
        let mut streamed_assistant_ids = Vec::<String>::new();
        let mut turn_started = false;

        loop {
            let event = client_events.recv().await.map_err(|error| {
                ProviderError::Runtime(format!("ACP event stream closed during turn: {error}"))
            })?;
            match event {
                AcpClientEvent::Notification { method, params } if method == "session/update" => {
                    if params.get("sessionId").and_then(Value::as_str)
                        != Some(session.session_id.as_str())
                    {
                        continue;
                    }
                    let update = params.get("update").cloned().unwrap_or(Value::Null);
                    match update.get("sessionUpdate").and_then(Value::as_str) {
                        Some("state_update")
                            if update.get("state").and_then(Value::as_str) == Some("running")
                                && !turn_started =>
                        {
                            turn_started = true;
                            events
                                .send(ProviderEvent::TurnStarted {
                                    thread_id: thread_id.clone(),
                                    run_id: run_id.clone(),
                                })
                                .await
                                .map_err(|_| ProviderError::EventConsumerStopped)?;
                        }
                        Some("agent_message_chunk") => {
                            let external_id = update
                                .get("messageId")
                                .and_then(Value::as_str)
                                .unwrap_or("agent-message")
                                .to_owned();
                            let message_id = assistant_ids
                                .entry(external_id.clone())
                                .or_default()
                                .clone();
                            streamed_assistant_ids.push(external_id);
                            if let Some(text) = content_text(update.get("content")) {
                                events
                                    .send(ProviderEvent::AssistantDelta {
                                        thread_id: thread_id.clone(),
                                        run_id: run_id.clone(),
                                        message_id,
                                        text,
                                    })
                                    .await
                                    .map_err(|_| ProviderError::EventConsumerStopped)?;
                            }
                        }
                        Some("agent_message") => {
                            let external_id = update
                                .get("messageId")
                                .and_then(Value::as_str)
                                .unwrap_or("agent-message")
                                .to_owned();
                            if streamed_assistant_ids.iter().any(|id| id == &external_id) {
                                continue;
                            }
                            let text = update
                                .get("content")
                                .and_then(Value::as_array)
                                .map(|blocks| {
                                    blocks
                                        .iter()
                                        .filter_map(|block| content_text(Some(block)))
                                        .collect::<String>()
                                })
                                .unwrap_or_default();
                            if !text.is_empty() {
                                events
                                    .send(ProviderEvent::AssistantDelta {
                                        thread_id: thread_id.clone(),
                                        run_id: run_id.clone(),
                                        message_id: assistant_ids
                                            .entry(external_id)
                                            .or_default()
                                            .clone(),
                                        text,
                                    })
                                    .await
                                    .map_err(|_| ProviderError::EventConsumerStopped)?;
                            }
                        }
                        Some("tool_call_update") => {
                            let external_id = update
                                .get("toolCallId")
                                .and_then(Value::as_str)
                                .unwrap_or("tool-call")
                                .to_owned();
                            let item_id = tool_ids.entry(external_id).or_default().clone();
                            let status = match update
                                .get("status")
                                .and_then(Value::as_str)
                                .unwrap_or("in_progress")
                            {
                                "pending" => TurnItemStatus::Pending,
                                "completed" => TurnItemStatus::Completed,
                                "failed" => TurnItemStatus::Failed,
                                "cancelled" => TurnItemStatus::Cancelled,
                                _ => TurnItemStatus::Streaming,
                            };
                            let title = update
                                .get("title")
                                .and_then(Value::as_str)
                                .or_else(|| update.get("name").and_then(Value::as_str))
                                .map(str::to_owned);
                            events
                                .send(ProviderEvent::TurnItemUpdate {
                                    thread_id: thread_id.clone(),
                                    run_id: run_id.clone(),
                                    item_id,
                                    kind: TurnItemKind::ToolCall,
                                    status,
                                    title,
                                    text: None,
                                    payload: Some(update.clone()),
                                })
                                .await
                                .map_err(|_| ProviderError::EventConsumerStopped)?;
                        }
                        Some("state_update")
                            if update.get("state").and_then(Value::as_str) == Some("idle") =>
                        {
                            let stop_reason = update
                                .get("stopReason")
                                .and_then(Value::as_str)
                                .unwrap_or("end_turn");
                            let (status, error) = match stop_reason {
                                "end_turn" => (TerminalRunStatus::Completed, None),
                                "cancelled" => (TerminalRunStatus::Cancelled, None),
                                "max_tokens" | "max_turn_requests" | "refusal" => (
                                    TerminalRunStatus::Failed,
                                    Some(format!("agent stopped: {stop_reason}")),
                                ),
                                other => (
                                    TerminalRunStatus::Failed,
                                    Some(format!("agent stopped with unknown reason: {other}")),
                                ),
                            };
                            events
                                .send(ProviderEvent::TurnFinished {
                                    thread_id,
                                    run_id,
                                    status,
                                    error,
                                })
                                .await
                                .map_err(|_| ProviderError::EventConsumerStopped)?;
                            return Ok(());
                        }
                        _ => {}
                    }
                }
                AcpClientEvent::Request { id, method, params }
                    if method == "session/request_permission" =>
                {
                    let decision =
                        if matches!(runtime_mode, RuntimeMode::Auto | RuntimeMode::FullAccess) {
                            PermissionDecision::Accept
                        } else {
                            let request_id = RuntimeRequestId::new();
                            let prompt = params
                                .get("title")
                                .and_then(Value::as_str)
                                .or_else(|| {
                                    params
                                        .get("toolCall")
                                        .and_then(|tool| tool.get("title"))
                                        .and_then(Value::as_str)
                                })
                                .unwrap_or("The agent requested permission")
                                .to_owned();
                            events
                                .send(ProviderEvent::PermissionRequested {
                                    thread_id: thread_id.clone(),
                                    run_id: run_id.clone(),
                                    request_id: request_id.clone(),
                                    kind: ProviderRequestKind::Permission,
                                    prompt: prompt.clone(),
                                    payload: Some(params.clone()),
                                })
                                .await
                                .map_err(|_| ProviderError::EventConsumerStopped)?;
                            request
                                .permission_handler
                                .request_permission(PermissionRequest {
                                    request_id,
                                    thread_id: thread_id.clone(),
                                    run_id: run_id.clone(),
                                    kind: ProviderRequestKind::Permission,
                                    prompt,
                                    payload: Some(params.clone()),
                                })
                                .await?
                        };
                    let response = permission_response(&decision, &params);
                    session
                        .client
                        .respond(id, response)
                        .await
                        .map_err(|error| {
                            ProviderError::Runtime(format!(
                                "failed to answer ACP permission request: {error}"
                            ))
                        })?;
                }
                AcpClientEvent::Closed { reason } => {
                    return Err(ProviderError::Runtime(format!(
                        "ACP transport closed during turn: {reason}"
                    )));
                }
                _ => {}
            }
        }
    }

    async fn interrupt_turn(
        &self,
        thread_id: ThreadId,
        _run_id: RunId,
    ) -> Result<(), ProviderError> {
        let key = thread_id.to_string();
        let Some(session) = self.sessions.lock().await.get(&key).cloned() else {
            return Ok(());
        };
        session
            .client
            .cancel(&session.session_id)
            .await
            .map_err(|error| ProviderError::Runtime(format!("ACP cancel failed: {error}")))
    }

    async fn close_thread(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        let key = thread_id.to_string();
        if let Some(session) = self.sessions.lock().await.remove(&key)
            && let Err(error) = session.child.lock().await.kill().await
        {
            tracing::warn!(%error, "failed to kill ACP child process");
        }
        Ok(())
    }
}

fn content_text(content: Option<&Value>) -> Option<String> {
    let content = content?;
    if content.get("type").and_then(Value::as_str) == Some("text") {
        return content
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_owned);
    }
    None
}

fn permission_response(decision: &PermissionDecision, params: &Value) -> Value {
    if matches!(decision, PermissionDecision::Cancel) {
        return serde_json::json!({"outcome":{"outcome":"cancelled"}});
    }
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let wanted = match decision {
        PermissionDecision::Accept => "allow_once",
        PermissionDecision::AcceptForSession | PermissionDecision::AcceptAlways => "allow_always",
        PermissionDecision::Decline => "reject_once",
        PermissionDecision::Cancel => unreachable!(),
    };
    let fallback_prefix = match decision {
        PermissionDecision::Accept
        | PermissionDecision::AcceptForSession
        | PermissionDecision::AcceptAlways => "allow",
        PermissionDecision::Decline => "reject",
        PermissionDecision::Cancel => unreachable!(),
    };
    let selected = options
        .iter()
        .find(|option| option.get("kind").and_then(Value::as_str) == Some(wanted))
        .or_else(|| {
            options.iter().find(|option| {
                option
                    .get("kind")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind.starts_with(fallback_prefix))
            })
        })
        .or_else(|| options.first());
    if let Some(option_id) = selected
        .and_then(|option| option.get("optionId"))
        .and_then(Value::as_str)
    {
        serde_json::json!({"outcome":{"outcome":"selected","optionId":option_id}})
    } else {
        serde_json::json!({"outcome":{"outcome":"cancelled"}})
    }
}
