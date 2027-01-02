use super::children::{Children, STATE_METHOD};
use super::prompting::native_steer;
use super::subagents::{Subagents, launch_tag};
use super::tool_calls::ToolCall;
use super::wire::{content_text, permission_response, plan_text, tool_status};
use super::{AcpSession, STEER_TIMEOUT, Steer, grok, opencode};
use crate::ProviderError;
use crate::approvals::{Approval, Approvals};
use crate::continuity::Binding;
use crate::driver::SteerDelivery;
use crate::event::{AssistantStream, ProviderEvent};
use crate::request::auto_approves;
use crate::user_input::{InputAdmission, InputRequests, Reply as InputReply, acp_form};
use meridian_acp::{AcpClientEvent, JsonRpcError};
use meridian_core::domain::{
    ContextUsage, PermissionDecision, ProviderRequestKind, RuntimeMode, TurnItemKind,
    TurnItemStatus,
};
use meridian_core::ids::{MessageId, RunId, ThreadId, TurnItemId};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, watch};

const BEFORE_MESSAGE: &str = "before:";

pub(super) struct TurnState {
    pub(super) binding: Binding,
    pub(super) session: Arc<AcpSession>,
    pub(super) input: InputRequests,
    pub(super) events: mpsc::Sender<ProviderEvent>,
    pub(super) thread_id: ThreadId,
    pub(super) run_id: RunId,
    pub(super) runtime_mode: RuntimeMode,
    pub(super) workspace_root: PathBuf,
    pub(super) attachment_paths: Vec<PathBuf>,
    pub(super) cancel: watch::Receiver<bool>,
    pub(super) message: Option<(MessageId, AssistantStream)>,
    pub(super) message_source: Option<String>,
    pub(super) reasoning: Option<TurnItemId>,
    pub(super) plan: Option<TurnItemId>,
    pub(super) tools: HashMap<String, ToolCall>,
    pub(super) subagents: Subagents,
    pub(super) children: Children,
    pub(super) question_tools: std::collections::HashSet<String>,
    pub(super) approvals: Approvals,
    pub(super) resend: Option<(Steer, tokio::time::Instant)>,
    pub(super) cancelled_for_steer: bool,
    pub(super) planning: bool,
    pub(super) replying: bool,
    pub(super) retry: Option<TurnItemId>,
    pub(super) usage: Option<ContextUsage>,
}

impl TurnState {
    pub(super) async fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.events
            .send(event)
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }

    pub(super) async fn settle_reasoning(&mut self) -> Result<(), ProviderError> {
        let Some(item_id) = self.reasoning.take() else {
            return Ok(());
        };
        self.emit(self.item(
            item_id,
            TurnItemKind::Reasoning,
            TurnItemStatus::Completed,
            None,
            None,
            None,
            false,
        ))
        .await
    }

    pub(super) async fn steer(&mut self, steer: Steer) -> Result<(), ProviderError> {
        if *self.cancel.borrow() || self.resend.is_some() {
            let _ = steer.reply.send(Ok(SteerDelivery::Unavailable));
            return Ok(());
        }
        if self.session.native_steering {
            self.settle_reasoning().await?;
            self.message = None;
            let client = self.session.client.clone();
            let session_id = self.session.session_id.clone();
            tokio::spawn(async move {
                let delivery = native_steer(&client, &session_id, steer.prompt).await;
                let _ = steer.reply.send(delivery);
            });
            return Ok(());
        }
        if !self.input.is_empty() || !self.approvals.is_empty() {
            let _ = steer.reply.send(Ok(SteerDelivery::Unavailable));
            return Ok(());
        }
        self.session
            .client
            .cancel(&self.session.session_id)
            .await
            .map_err(|error| self.session.failure("session/cancel failed", error))?;
        self.cancelled_for_steer = true;
        self.resend = Some((steer, tokio::time::Instant::now() + STEER_TIMEOUT));
        Ok(())
    }

    pub(super) async fn begin_prompt(&mut self) -> Result<(), ProviderError> {
        self.cancelled_for_steer = false;
        self.settle_reasoning().await?;
        self.message = None;
        self.plan = None;
        self.question_tools.clear();
        let working = self.calls_at_work();
        self.end_subagents(&working).await?;
        let (kept, over): (HashMap<_, _>, HashMap<_, _>) = std::mem::take(&mut self.tools)
            .into_iter()
            .partition(|(call, _)| working.contains(call));
        self.tools = kept;
        for tool in over.into_values() {
            let status = tool_status(tool.payload.get("status").and_then(Value::as_str));
            if status.is_open() {
                self.emit(self.item(
                    tool.item_id,
                    TurnItemKind::ToolCall,
                    TurnItemStatus::Cancelled,
                    None,
                    None,
                    None,
                    false,
                ))
                .await?;
            }
        }
        Ok(())
    }

    pub(super) async fn handle(&mut self, event: AcpClientEvent) -> Result<(), ProviderError> {
        match event {
            AcpClientEvent::Notification {
                method,
                params,
                received_at,
                ..
            } if method == "session/update" => {
                let session = params["sessionId"].as_str().unwrap_or_default();
                let own = session == self.session.session_id;
                if !own && (!self.children.knows(session) || self.children.is_opencode(session)) {
                    return Ok(());
                }
                if own && let Some(grok) = self.session.grok.clone() {
                    if let Some(source) = grok::prompt_id(&params)
                        && self.message_source.as_deref() != Some(source)
                    {
                        self.message = None;
                        self.message_source = Some(source.to_owned());
                    }
                    self.on_grok_usage(&grok, &params).await?;
                }
                let update = params.get("update").cloned().unwrap_or(Value::Null);
                match update["sessionUpdate"].as_str() {
                    Some("subagent_update") => {
                        return self.on_child_report(session, &update).await;
                    }
                    Some("session_message") => return self.on_session_message(&update).await,
                    _ if !own => return self.on_child_update(session, &update).await,
                    _ => {}
                }
                let answered = matches!(
                    update.get("sessionUpdate").and_then(Value::as_str),
                    Some(
                        "agent_message_chunk"
                            | "agent_thought_chunk"
                            | "tool_call"
                            | "tool_call_update"
                            | "plan"
                    )
                ) && launch_tag(&update).is_none();
                if answered {
                    self.children.wake.heard();
                    self.end_grok_retry().await?;
                }
                self.binding
                    .report(
                        answered,
                        &self.session.memory,
                        &self.session.session_id,
                        &self.events,
                    )
                    .await?;
                self.on_update(update, received_at).await
            }
            AcpClientEvent::Request { id, method, params } => {
                self.binding
                    .report(
                        launch_tag(&params["toolCall"]).is_none(),
                        &self.session.memory,
                        &self.session.session_id,
                        &self.events,
                    )
                    .await?;
                self.on_request(id, &method, params).await
            }
            AcpClientEvent::Notification { method, params, .. }
                if method == opencode::UPDATE_METHOD =>
            {
                self.on_opencode_child(&params).await
            }
            AcpClientEvent::Notification { method, params, .. } if method == STATE_METHOD => {
                if params["sessionId"].as_str() == Some(&self.session.session_id) {
                    self.children.report_state(&params);
                }
                Ok(())
            }
            AcpClientEvent::Notification { method, params, .. }
                if method == "_x.ai/session_notification" =>
            {
                match self.session.grok.clone() {
                    Some(grok) => self.on_grok_notification(&grok, &params).await,
                    None => Ok(()),
                }
            }
            AcpClientEvent::Notification { method, params, .. }
                if method == "_x.ai/queue/changed" =>
            {
                self.on_grok_queue(&params);
                Ok(())
            }
            AcpClientEvent::Notification { method, params, .. } if method == "$/cancel_request" => {
                self.approvals.withdraw(&params["requestId"]).await?;
                self.input.withdraw(&params["requestId"]).await
            }
            AcpClientEvent::Closed { reason } => {
                Err(self.session.failure("agent transport closed", reason))
            }
            AcpClientEvent::Malformed { error } => {
                tracing::debug!(%error, "ignored malformed ACP message");
                Ok(())
            }
            AcpClientEvent::Notification { .. } => Ok(()),
        }
    }

    async fn on_update(
        &mut self,
        update: Value,
        received_at: Instant,
    ) -> Result<(), ProviderError> {
        if let Some(launch) = self.launch_of(&update) {
            return self.on_subagent_update(&launch, &update).await;
        }
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("current_mode_update") => {
                if update["currentModeId"] == grok::DEFAULT_MODE {
                    self.planning = false;
                }
                Ok(())
            }
            Some("config_option_update") => Ok(()),
            Some("cursor_update") => {
                let cursor = update["cursorId"].as_str();
                if let Some(cursor) = cursor.filter(|id| id.starts_with(BEFORE_MESSAGE))
                    && update["capabilities"]["fork"].is_object()
                {
                    self.binding.starts_after(cursor);
                }
                Ok(())
            }
            Some("usage_update") => {
                let Some(used) = update.get("used").and_then(Value::as_u64) else {
                    return Ok(());
                };
                let size = update.get("size").and_then(Value::as_u64);
                self.emit(ProviderEvent::ContextUsage {
                    thread_id: self.thread_id.clone(),
                    run_id: self.run_id.clone(),
                    usage: ContextUsage::new(used, size),
                })
                .await
            }
            Some("agent_message_chunk") => {
                let Some(text) =
                    content_text(update.get("content")).filter(|text| !text.is_empty())
                else {
                    return Ok(());
                };
                self.settle_reasoning().await?;
                self.follow_message(&update);
                let (message_id, stream) = self.message.get_or_insert_with(Default::default);
                let message_id = message_id.clone();
                let stream_timing = Some(stream.record(received_at, text.len()));
                self.emit(ProviderEvent::AssistantDelta {
                    thread_id: self.thread_id.clone(),
                    run_id: self.run_id.clone(),
                    message_id,
                    text,
                    stream_timing,
                })
                .await
            }
            Some("agent_thought_chunk") => {
                let Some(text) = content_text(update.get("content")) else {
                    return Ok(());
                };
                self.message = None;
                let item_id = self.reasoning.get_or_insert_with(TurnItemId::new).clone();
                self.emit(self.item(
                    item_id,
                    TurnItemKind::Reasoning,
                    TurnItemStatus::Streaming,
                    None,
                    Some(text),
                    None,
                    true,
                ))
                .await
            }
            Some("plan") => {
                self.message = None;
                self.settle_reasoning().await?;
                let entries = update.get("entries").cloned().unwrap_or(json!([]));
                let item_id = self.plan.get_or_insert_with(TurnItemId::new).clone();
                let text = plan_text(&entries);
                self.emit(self.item(
                    item_id,
                    TurnItemKind::Plan,
                    TurnItemStatus::Streaming,
                    Some("Plan".to_owned()),
                    Some(text),
                    Some(json!({ "entries": entries })),
                    false,
                ))
                .await
            }
            Some("tool_call") | Some("tool_call_update") => {
                self.message = None;
                self.settle_reasoning().await?;
                self.on_tool_call(&update, None).await
            }
            _ => Ok(()),
        }
    }

    #[expect(clippy::too_many_arguments, reason = "wire fields")]
    pub(super) fn item(
        &self,
        item_id: TurnItemId,
        kind: TurnItemKind,
        status: TurnItemStatus,
        title: Option<String>,
        text: Option<String>,
        payload: Option<Value>,
        append_text: bool,
    ) -> ProviderEvent {
        ProviderEvent::TurnItemUpdate {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            item_id,
            parent_item_id: None,
            kind,
            status,
            title,
            text,
            payload,
            append_text,
        }
    }

    async fn on_request(
        &mut self,
        id: Value,
        method: &str,
        params: Value,
    ) -> Result<(), ProviderError> {
        let response = match method {
            "session/request_permission" => return self.on_permission(id, params).await,
            "elicitation/create" | "session/create_elicitation" => {
                return self.on_elicitation(id, params).await;
            }
            grok::QUESTION if self.session.grok.is_some() => {
                return self.on_grok_question(id, params).await;
            }
            grok::PLAN_APPROVAL if self.session.grok.is_some() => {
                return self.on_grok_plan(id, params).await;
            }
            "fs/read_text_file" => self.read_text_file(&params).await,
            "fs/write_text_file" => self.write_text_file(&params).await,
            _ => Err(JsonRpcError {
                code: -32601,
                message: format!("method not supported by Meridian: {method}"),
                data: None,
            }),
        };
        let sent = match response {
            Ok(result) => self.session.client.respond(id, result).await,
            Err(error) => self.session.client.respond_error(id, error).await,
        };
        sent.map_err(|error| {
            self.session
                .failure("failed to answer agent request", error)
        })
    }

    async fn on_elicitation(&mut self, id: Value, params: Value) -> Result<(), ProviderError> {
        let session = params["sessionId"].as_str().unwrap_or_default();
        let matches_session = session == self.session.session_id || self.children.knows(session);
        let form = matches_session
            .then(|| acp_form(&params, self.session.opencode))
            .flatten();
        let parent_item_id = self.begin_request(&params).await?;
        let admission = self
            .input
            .open(
                &self.session.client,
                id,
                parent_item_id,
                form,
                InputReply::Acp(Default::default()),
                None,
            )
            .await?;
        if matches_session && !matches!(admission, InputAdmission::Ignored) {
            if let Some(tool_id) = params["toolCallId"].as_str() {
                self.question_tools.insert(tool_id.to_owned());
                self.tools.remove(tool_id);
            }
            if matches!(admission, InputAdmission::Unavailable) {
                return self
                    .emit(self.item(
                        TurnItemId::new(),
                        TurnItemKind::Error,
                        TurnItemStatus::Failed,
                        Some("Agent question not shown".into()),
                        Some("Meridian couldn't display this request. Ask the agent to ask in chat instead.".into()),
                        None,
                        false,
                    ))
                    .await;
            }
        }
        Ok(())
    }

    async fn on_permission(&mut self, id: Value, params: Value) -> Result<(), ProviderError> {
        let parent_item_id = self.begin_request(&params).await?;
        let tool_kind = params
            .pointer("/toolCall/kind")
            .and_then(Value::as_str)
            .unwrap_or("other");
        let kind = match tool_kind {
            "execute" => ProviderRequestKind::Command,
            "edit" | "delete" | "move" => ProviderRequestKind::FileChange,
            "read" | "search" => ProviderRequestKind::FileRead,
            _ => ProviderRequestKind::Permission,
        };
        if let Some(grok) = self.session.grok.clone() {
            return self
                .on_grok_permission(grok, id, parent_item_id, kind, params)
                .await;
        }
        if auto_approves(&self.runtime_mode, &kind) {
            let response = permission_response(&PermissionDecision::Accept, &params);
            return self
                .session
                .client
                .respond(id, response)
                .await
                .map_err(|error| self.session.failure("failed to answer permission", error));
        }

        let prompt = params
            .pointer("/toolCall/title")
            .or_else(|| params.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("The agent requested permission")
            .to_owned();
        let approval = Approval {
            parent_item_id,
            kind,
            prompt,
            payload: params.clone(),
        };
        self.approvals
            .ask(&self.session.client, id, approval, move |decision| {
                permission_response(decision, &params)
            })
            .await
    }
}
