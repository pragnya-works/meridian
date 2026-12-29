use super::CodexProvider;
use super::app_server::{HANDSHAKE_TIMEOUT, unconfirmed};
use super::stream::ItemStream;
use super::subagents::{SubAgent, Workers};
use super::thread::{ActiveTurn, CodexThread, Resume, TurnGuard};
use crate::ProviderError;
use crate::approvals::Approvals;
use crate::continuity::{Binding, with_preamble};
use crate::driver::{ProviderDriver, SteerDelivery};
use crate::event::ProviderEvent;
use crate::inbox::Inbox;
use crate::request::{ProviderTurnRequest, turn_cwd};
use crate::user_input::InputRequests;
use meridian_acp::{AcpClientEvent, AcpError};
use meridian_core::domain::{ContextUsage, InteractionMode, Message, RuntimeMode};
use meridian_core::ids::{RunId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, watch};

pub(super) fn text_input(text: &str) -> Value {
    json!({ "type": "text", "text": text, "text_elements": [] })
}

pub(super) fn turn_input(
    message: &Message,
    attachments: &[crate::request::ProviderAttachment],
) -> Vec<Value> {
    let mut input = vec![text_input(&crate::prompt_text(&message.text, attachments))];
    input.extend(
        attachments
            .iter()
            .filter(|file| file.native_image())
            .map(|file| json!({"type": "localImage", "path": file.path})),
    );
    input
}

pub(super) struct Policy {
    pub(super) approval: &'static str,
    pub(super) sandbox: &'static str,
    sandbox_policy: Value,
}

impl Policy {
    pub(super) fn for_mode(mode: &RuntimeMode) -> Self {
        match mode {
            RuntimeMode::FullAccess => Self {
                approval: "never",
                sandbox: "danger-full-access",
                sandbox_policy: json!({ "type": "dangerFullAccess" }),
            },
            RuntimeMode::Auto => Self {
                approval: "on-request",
                sandbox: "workspace-write",
                sandbox_policy: json!({ "type": "workspaceWrite" }),
            },
            RuntimeMode::AutoAcceptEdits => Self {
                approval: "untrusted",
                sandbox: "workspace-write",
                sandbox_policy: json!({ "type": "workspaceWrite" }),
            },
            RuntimeMode::ApprovalRequired => Self {
                approval: "untrusted",
                sandbox: "read-only",
                sandbox_policy: json!({ "type": "readOnly" }),
            },
        }
    }
}

fn codex_context_usage(usage: &Value) -> Option<ContextUsage> {
    let used = usage.pointer("/last/totalTokens")?.as_u64()?;
    let window = usage.get("modelContextWindow").and_then(Value::as_u64);
    Some(ContextUsage::new(used, window))
}

type Outcome = (TerminalRunStatus, Option<String>);

pub(super) async fn stopped(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|stopped| *stopped).await;
}

pub(super) struct CodexTurn {
    binding: Binding,
    pub(super) thread: Arc<CodexThread>,
    pub(super) input: InputRequests,
    pub(super) events: mpsc::Sender<ProviderEvent>,
    pub(super) thread_id: ThreadId,
    pub(super) run_id: RunId,
    pub(super) runtime_mode: RuntimeMode,
    pub(super) approvals: Approvals,
    pub(super) cancel: watch::Receiver<bool>,
    pub(super) turn_id: Option<String>,
    pub(super) stream: ItemStream,
    pub(super) sub_agents: HashMap<String, SubAgent>,
    pub(super) last_error: Option<String>,
    pub(super) outcome: Option<Outcome>,
}

impl CodexTurn {
    pub(super) async fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.events
            .send(event)
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }

    fn adopt_turn_id(&mut self, turn_id: &str) {
        if self.turn_id.is_some() {
            return;
        }
        self.binding.position(turn_id);
        self.turn_id = Some(turn_id.to_owned());
        let interrupt = {
            let active = self
                .thread
                .active
                .lock()
                .expect("codex turn mutex poisoned");
            if let Some(active) = active.as_ref() {
                active.turn_id.send_replace(Some(turn_id.to_owned()));
            }
            *self.cancel.borrow()
        };
        if interrupt {
            self.thread
                .server
                .interrupt(self.thread.codex_id.clone(), turn_id.to_owned());
        }
    }

    pub(super) async fn resume(&mut self, resume: Resume, params: &Value) {
        let mut params = params.clone();
        params["input"] = json!(resume.input);
        params["clientUserMessageId"] = json!(resume.message_id);
        let start = self.thread.server.client.request("turn/start", params);
        let delivery = match tokio::time::timeout(HANDSHAKE_TIMEOUT, start).await {
            Ok(Ok(started)) => {
                self.outcome = None;
                self.last_error = None;
                self.turn_id = None;
                let mut active = self
                    .thread
                    .active
                    .lock()
                    .expect("codex turn mutex poisoned");
                if let Some(active) = active.as_mut() {
                    active.answered = false;
                    active.turn_id.send_replace(None);
                }
                drop(active);
                if let Some(turn_id) = started.pointer("/turn/id").and_then(Value::as_str) {
                    self.adopt_turn_id(turn_id);
                }
                Ok(SteerDelivery::Accepted)
            }
            Ok(Err(AcpError::JsonRpc(..))) => Ok(SteerDelivery::Unavailable),
            _ => Err(unconfirmed()),
        };
        let _ = resume.reply.send(delivery);
    }

    pub(super) fn answered(&mut self, outcome: Outcome) {
        self.outcome = Some(outcome);
        if let Some(active) = self
            .thread
            .active
            .lock()
            .expect("codex turn mutex poisoned")
            .as_mut()
        {
            active.answered = true;
        }
    }

    async fn handle(&mut self, event: AcpClientEvent) -> Result<(), ProviderError> {
        match event {
            AcpClientEvent::Notification {
                method,
                params,
                received_at,
                ..
            } => self.on_notification(&method, params, received_at).await,
            AcpClientEvent::Request { id, method, params } => {
                self.on_request(id, &method, params).await
            }
            AcpClientEvent::Closed { reason } => Err(self
                .thread
                .server
                .failure("app-server exited during turn", reason)),
            AcpClientEvent::Malformed { .. } => Ok(()),
        }
    }

    pub(super) async fn on_notification(
        &mut self,
        method: &str,
        params: Value,
        received_at: Instant,
    ) -> Result<(), ProviderError> {
        if let Some(thread) = self.sub_agent_thread(&params) {
            return self
                .on_sub_agent_notification(&thread, method, params, received_at)
                .await;
        }
        if let (Some(theirs), Some(ours)) = (
            params.get("turnId").and_then(Value::as_str),
            self.turn_id.as_deref(),
        ) && theirs != ours
        {
            return Ok(());
        }
        match method {
            "serverRequest/resolved" => self.withdraw(&params["requestId"]).await?,
            "turn/started" => {
                if let Some(turn_id) = params.pointer("/turn/id").and_then(Value::as_str) {
                    self.adopt_turn_id(turn_id);
                }
            }
            "thread/tokenUsage/updated" => {
                if let Some(usage) = codex_context_usage(&params["tokenUsage"]) {
                    self.emit(ProviderEvent::ContextUsage {
                        thread_id: self.thread_id.clone(),
                        run_id: self.run_id.clone(),
                        usage,
                    })
                    .await?;
                }
            }
            "error" => {
                if params.get("willRetry").and_then(Value::as_bool) != Some(true)
                    && let Some(message) = params.pointer("/error/message").and_then(Value::as_str)
                {
                    self.last_error = Some(message.to_owned());
                }
            }
            "turn/completed" => {
                let turn = &params["turn"];
                let id = turn.get("id").and_then(Value::as_str);
                if let (Some(id), Some(ours)) = (id, self.turn_id.as_deref())
                    && id != ours
                {
                    return Ok(());
                }
                if let Some(id) = id {
                    self.adopt_turn_id(id);
                }
                let stopped = *self.cancel.borrow();
                let outcome = turn_outcome(turn, stopped, self.last_error.take());
                self.answered(outcome);
            }
            _ => {
                self.stream
                    .on_notification(method, &params, received_at)
                    .await?;
                self.on_relayed(&params["item"]);
                self.place_launched(None, &params["item"]);
            }
        }
        Ok(())
    }
}

pub(super) fn turn_outcome(turn: &Value, stopped: bool, last_error: Option<String>) -> Outcome {
    let error = turn
        .pointer("/error/message")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or(last_error);
    match turn.get("status").and_then(Value::as_str) {
        Some("completed") => (TerminalRunStatus::Completed, None),
        Some("interrupted") if stopped => (TerminalRunStatus::Interrupted, None),
        Some("interrupted") => (TerminalRunStatus::Cancelled, error),
        Some("failed") => (
            TerminalRunStatus::Failed,
            Some(error.unwrap_or_else(|| "codex turn failed".to_owned())),
        ),
        other => (
            TerminalRunStatus::Failed,
            Some(format!(
                "codex turn ended with unexpected status {}",
                other.unwrap_or("none")
            )),
        ),
    }
}

impl CodexProvider {
    pub(super) async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let thread = self.thread_for(&request).await?;
        let _turn_lock = thread.turn_lock.lock().await;
        let mut inbox = Inbox::new(
            thread.server.router.open_conversation(&thread.codex_id),
            thread.server.client.clone(),
        );
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (resume, mut resumes) = mpsc::unbounded_channel();
        *thread.active.lock().expect("codex turn mutex poisoned") = Some(ActiveTurn {
            run_id: request.run.id.clone(),
            turn_id: watch::Sender::new(None),
            cancel: cancel_tx,
            answered: false,
            resume,
            sub_agents: Workers::default(),
        });
        let _guard = TurnGuard(thread.clone());

        let preamble = thread
            .memory
            .preamble(&request.conversation, &request.prompt.text);
        let mut prompt = request.prompt.clone();
        prompt.text = with_preamble(preamble.text, &prompt.text);
        let mut turn = CodexTurn {
            binding: Binding::new(&request.thread.id, &request.run.id, &preamble),
            thread: thread.clone(),
            input: InputRequests::new(&request, events.clone(), cancel_rx.clone()),
            thread_id: request.thread.id.clone(),
            run_id: request.run.id.clone(),
            runtime_mode: request.thread.runtime_mode.clone(),
            approvals: Approvals::new(&request, events.clone(), cancel_rx.clone()),
            cancel: cancel_rx,
            turn_id: None,
            stream: ItemStream::new(
                events.clone(),
                request.thread.id.clone(),
                request.run.id.clone(),
            ),
            events,
            sub_agents: HashMap::new(),
            last_error: None,
            outcome: None,
        };
        turn.emit(ProviderEvent::TurnStarted {
            thread_id: turn.thread_id.clone(),
            run_id: turn.run_id.clone(),
        })
        .await?;

        let policy = Policy::for_mode(&request.thread.runtime_mode);
        let mut params = json!({
            "threadId": thread.codex_id,
            "input": turn_input(&prompt, &request.attachments),
            "cwd": turn_cwd(&request),
            "approvalPolicy": policy.approval,
            "sandboxPolicy": policy.sandbox_policy,
            "summary": "auto",
        });
        let selection = &request.thread.model_selection;
        if let Some(model) = selection.model.as_deref() {
            params["model"] = json!(model);
        }
        if let Some(effort) = selection
            .options
            .get("effort")
            .or_else(|| selection.options.get("reasoningEffort"))
            .and_then(Value::as_str)
        {
            let supported = match self.list_models(&turn_cwd(&request)).await {
                Ok(models) => {
                    let model = selection
                        .model
                        .as_ref()
                        .and_then(|selected| models.iter().find(|model| &model.id == selected))
                        .or_else(|| models.iter().find(|model| model.is_default));
                    model.is_some_and(|model| {
                        model
                            .reasoning_efforts
                            .iter()
                            .any(|option| option.id == effort)
                    })
                }
                Err(_) => false,
            };
            if supported {
                params["effort"] = json!(effort);
            }
        }
        let is_plan = request.thread.interaction_mode == InteractionMode::Plan;
        use std::sync::atomic::Ordering::Relaxed;
        if is_plan || thread.used_plan.load(Relaxed) {
            let model = match selection.model.as_ref().or(thread.default_model.as_ref()) {
                Some(model) => Some(model.clone()),
                None => {
                    tokio::time::timeout(HANDSHAKE_TIMEOUT, self.list_models(&turn_cwd(&request)))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .and_then(|models| {
                            models
                                .into_iter()
                                .find(|model| model.is_default)
                                .map(|model| model.id)
                        })
                }
            }
            .ok_or_else(|| {
                ProviderError::Runtime("Select a Codex model before using Plan mode.".into())
            })?;
            params["collaborationMode"] = json!({
                "mode": if is_plan { "plan" } else { "default" },
                "settings": { "model": model, "reasoning_effort": params.get("effort"), "developer_instructions": null },
            });
            if is_plan {
                thread.used_plan.store(true, Relaxed);
            }
        }

        let start = thread.server.client.request("turn/start", params.clone());
        tokio::pin!(start);
        let mut start_answered = false;
        let (status, error) = loop {
            tokio::select! {
                biased;
                event = inbox.recv() => match event {
                    Some(event) => turn.handle(event).await?,
                    None => return Err(thread.server.failure("turn route closed", "app-server stopped")),
                },
                result = &mut start, if !start_answered => {
                    start_answered = true;
                    match result {
                        Ok(value) => {
                            if let Some(turn_id) = value.pointer("/turn/id").and_then(Value::as_str) {
                                turn.adopt_turn_id(turn_id);
                            }
                        }
                        Err(error) if thread.server.closed() => {
                            return Err(thread.server.failure("app-server exited during turn", error));
                        }
                        Err(error) => break (
                            TerminalRunStatus::Failed,
                            Some(format!("turn/start failed: {error}")),
                        ),
                    }
                }
                answer = turn.input.next() => turn.input.finish(&thread.server.client, answer).await?,
                () = stopped(&mut turn.cancel), if turn.outcome.is_some() => {
                    break match turn.outcome.take() {
                        Some((TerminalRunStatus::Completed, _)) | None => {
                            (TerminalRunStatus::Interrupted, None)
                        }
                        Some(outcome) => outcome,
                    };
                }
                Some(resume) = resumes.recv(), if turn.outcome.is_some() => {
                    turn.resume(resume, &params).await;
                }
            }
            turn.binding
                .report(
                    turn.turn_id.is_some(),
                    &thread.memory,
                    &thread.codex_id,
                    &turn.events,
                )
                .await?;
            if inbox.is_empty()
                && !turn.sub_agents_work()
                && let Some(outcome) = turn.outcome.take()
            {
                break outcome;
            }
        };
        turn.binding
            .report(
                turn.turn_id.is_some(),
                &thread.memory,
                &thread.codex_id,
                &turn.events,
            )
            .await?;
        turn.settle_sub_agents(status).await?;
        turn.stream.settle_open_items(status).await?;
        turn.emit(ProviderEvent::TurnFinished {
            thread_id: turn.thread_id.clone(),
            run_id: turn.run_id.clone(),
            status,
            error,
        })
        .await
    }
}
