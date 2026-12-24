//! Native Codex adapter over `codex app-server`.
//!
//! Codex speaks newline-delimited JSON-RPC over stdio, so the ACP transport
//! carries it unchanged. One app-server process serves every Meridian thread
//! of a provider instance, and agent traffic is routed to the owning turn by
//! its Codex thread id.

use async_trait::async_trait;
use meridian_acp::{AcpClient, AcpClientEvent, AcpError, JsonRpcError, StderrTail, spawn_process};
use meridian_core::domain::{ContextUsage, InteractionMode, Message, RuntimeMode};
use meridian_core::ids::{RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::process::Child;
use tokio::sync::{Mutex, mpsc, oneshot, watch};

mod items;
mod requests;
mod router;
mod servers;
mod stream;
mod subagents;

use crate::approvals::Approvals;
use crate::continuity::{Binding, Holds, SessionMemory, with_preamble};
use crate::inbox::Inbox;
use crate::slots::Slots;
use crate::user_input::InputRequests;
use crate::{
    IsolatedPrompt, ModelOption, ProviderCapabilities, ProviderDescriptor, ProviderDriver,
    ProviderError, ProviderEvent, ProviderTurnRequest, SteerDelivery, SubAgentMessage, turn_cwd,
};
use router::{Router, spawn_pump};
use stream::ItemStream;
use subagents::{SubAgent, Workers};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MODEL_PAGES: usize = 20;
/// How long Codex may take to reopen a thread before a new one replaces it.
const RESUME_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub struct CodexConfig {
    pub instance_id: String,
    pub display_name: String,
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

pub struct CodexProvider {
    config: CodexConfig,
    server: Mutex<Option<Arc<AppServer>>>,
    threads: Slots<Arc<CodexThread>>,
    models: std::sync::Mutex<Option<Vec<ModelOption>>>,
}

struct AppServer {
    client: AcpClient,
    child: Mutex<Child>,
    stderr: StderrTail,
    router: Router,
    name: String,
}

impl AppServer {
    fn closed(&self) -> bool {
        self.client.close_reason().is_some()
    }

    /// Stops a Codex turn without holding up the event loop that needs to
    /// keep reading while Codex answers.
    fn interrupt(&self, thread_id: String, turn_id: String) {
        let client = self.client.clone();
        tokio::spawn(async move {
            let params = json!({ "threadId": thread_id, "turnId": turn_id });
            if let Err(error) = client.request("turn/interrupt", params).await {
                tracing::warn!(%error, "codex turn/interrupt failed");
            }
        });
    }

    /// Adds `input` to a running turn, given as Codex thread id and turn id.
    async fn steer(
        &self,
        (thread_id, turn_id): (&str, &str),
        message_id: &str,
        input: Vec<Value>,
    ) -> Result<SteerDelivery, ProviderError> {
        let params = json!({
            "threadId": thread_id,
            "expectedTurnId": turn_id,
            "clientUserMessageId": message_id,
            "input": input,
        });
        let reply = self.client.request("turn/steer", params);
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, reply).await {
            Ok(Ok(result)) if result.get("turnId").and_then(Value::as_str) == Some(turn_id) => {
                Ok(SteerDelivery::Accepted)
            }
            Ok(Err(AcpError::JsonRpc(code, message)))
                if matches!(code, -32601 | -32602)
                    || message == "no active turn to steer"
                    || message.starts_with("expected active turn id ")
                    || message.contains("does not accept steering") =>
            {
                Ok(SteerDelivery::Unavailable)
            }
            // An invalid request is turned down before it does anything.
            Ok(Err(AcpError::JsonRpc(-32600, message))) => Err(ProviderError::Runtime(format!(
                "Codex refused the message: {message}"
            ))),
            _ => Err(unconfirmed()),
        }
    }

    fn failure(&self, context: &str, error: impl Display) -> ProviderError {
        let stderr = self.stderr.snapshot();
        let detail = if stderr.is_empty() {
            String::new()
        } else {
            let lines = stderr.lines().collect::<Vec<_>>();
            format!(
                "\ncodex stderr:\n{}",
                lines[lines.len().saturating_sub(20)..].join("\n")
            )
        };
        ProviderError::Runtime(format!("{}: {context}: {error}{detail}", self.name))
    }
}

fn unconfirmed() -> ProviderError {
    ProviderError::Unconfirmed("Codex did not confirm whether it received the message.".into())
}

struct CodexThread {
    codex_id: String,
    memory: SessionMemory,
    default_model: Option<String>,
    used_plan: std::sync::atomic::AtomicBool,
    server: Arc<AppServer>,
    turn_lock: Mutex<()>,
    active: std::sync::Mutex<Option<ActiveTurn>>,
}

impl CodexThread {
    /// Gives the agent of the conversation more input during `run_id`.
    async fn tell(
        &self,
        run_id: &RunId,
        message_id: &str,
        input: Vec<Value>,
    ) -> Result<SteerDelivery, ProviderError> {
        let Some((mut turn_id, resume)) = self
            .active
            .lock()
            .expect("codex turn mutex poisoned")
            .as_ref()
            .filter(|active| active.run_id == *run_id && !*active.cancel.borrow())
            .map(|active| {
                let resume = active.answered.then(|| active.resume.clone());
                (active.turn_id.subscribe(), resume)
            })
        else {
            return Ok(SteerDelivery::Unavailable);
        };
        if let Some(resume) = resume {
            let (reply, delivery) = oneshot::channel();
            let message_id = message_id.to_owned();
            let _ = resume.send(Resume {
                message_id,
                input,
                reply,
            });
            // A run that ends before it takes the message drops it unanswered.
            return delivery.await.unwrap_or(Ok(SteerDelivery::Unavailable));
        }
        let expected = match tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            turn_id.wait_for(Option::is_some),
        )
        .await
        {
            Ok(Ok(id)) => id.clone().expect("turn id is present"),
            _ => return Ok(SteerDelivery::Unavailable),
        };
        let turn = (self.codex_id.as_str(), expected.as_str());
        self.server.steer(turn, message_id, input).await
    }
}

struct ActiveTurn {
    run_id: RunId,
    turn_id: watch::Sender<Option<String>>,
    cancel: watch::Sender<bool>,
    /// The agent itself is done; only its sub-agents still work.
    answered: bool,
    /// Takes messages for the agent once it is done.
    resume: mpsc::UnboundedSender<Resume>,
    /// Codex does not stop these with the turn that launched them.
    sub_agents: Workers,
}

/// A message for an agent that is done while its sub-agents still work. It
/// starts another Codex turn in the same run.
struct Resume {
    message_id: String,
    input: Vec<Value>,
    reply: oneshot::Sender<Result<SteerDelivery, ProviderError>>,
}

impl ActiveTurn {
    /// Marks the turn as stopped and names the Codex turns still running.
    fn cancel(&self) -> (Option<String>, Vec<(String, String)>) {
        self.cancel.send_replace(true);
        let own = self.turn_id.borrow().clone().filter(|_| !self.answered);
        (own, self.sub_agents.running())
    }
}

/// Unregisters a turn's route and interrupt handle, including on early return.
struct TurnGuard(Arc<CodexThread>);

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.0.server.router.close(&self.0.codex_id);
        if let Ok(mut active) = self.0.active.lock() {
            *active = None;
        }
    }
}

/// Removes a hidden prompt thread's route and stops its turn if the caller is
/// cancelled or times out. Normal completion flips `active` off first.
struct PromptGuard {
    server: Arc<AppServer>,
    codex_id: String,
    turn_id: Arc<std::sync::Mutex<Option<String>>>,
    active: std::sync::atomic::AtomicBool,
}

impl PromptGuard {
    fn finish(&self) {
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

fn text_input(text: &str) -> Value {
    json!({ "type": "text", "text": text, "text_elements": [] })
}

fn turn_input(message: &Message, attachments: &[crate::ProviderAttachment]) -> Vec<Value> {
    let mut input = vec![text_input(&crate::prompt_text(&message.text, attachments))];
    input.extend(
        attachments
            .iter()
            .filter(|file| file.native_image())
            .map(|file| json!({"type": "localImage", "path": file.path})),
    );
    input
}

/// Codex approval and sandbox settings for a Meridian runtime mode.
struct Policy {
    approval: &'static str,
    sandbox: &'static str,
    sandbox_policy: Value,
}

impl Policy {
    fn for_mode(mode: &RuntimeMode) -> Self {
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

impl CodexProvider {
    pub fn new(config: CodexConfig) -> Self {
        Self {
            config,
            server: Mutex::new(None),
            threads: Slots::default(),
            models: std::sync::Mutex::new(None),
        }
    }

    async fn server(&self) -> Result<Arc<AppServer>, ProviderError> {
        let mut slot = self.server.lock().await;
        if let Some(server) = slot.as_ref()
            && !server.closed()
        {
            return Ok(server.clone());
        }
        let process = spawn_process(
            &self.config.program,
            &self.config.args,
            None,
            &self.config.env,
        )
        .map_err(|error| {
            ProviderError::Runtime(format!(
                "{}: failed to start `{}`: {error}",
                self.config.instance_id, self.config.program
            ))
        })?;
        let router = Router::default();
        spawn_pump(process.client.clone(), process.events, router.clone());
        let server = Arc::new(AppServer {
            client: process.client,
            child: Mutex::new(process.child),
            stderr: process.stderr,
            router,
            name: self.config.instance_id.clone(),
        });
        let initialize = server.client.request(
            "initialize",
            json!({
                "clientInfo": {
                    "name": "meridian",
                    "title": "Meridian",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": { "experimentalApi": true },
            }),
        );
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, initialize).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => return Err(server.failure("initialize failed", error)),
            Err(_) => return Err(server.failure("initialize failed", "timed out")),
        }
        server
            .client
            .notify("initialized", json!({}))
            .await
            .map_err(|error| server.failure("initialized failed", error))?;
        *slot = Some(server.clone());
        Ok(server)
    }

    async fn thread_for(
        &self,
        request: &ProviderTurnRequest,
    ) -> Result<Arc<CodexThread>, ProviderError> {
        let mut current = self.threads.open(&request.thread.id).await;
        let previous = current.clone();
        if let Some(thread) = &previous
            && !thread.server.closed()
        {
            return Ok(thread.clone());
        }
        let server = self.server().await?;
        let policy = Policy::for_mode(&request.thread.runtime_mode);
        let cwd = turn_cwd(request);
        let mut settings = json!({
            "cwd": cwd,
            "approvalPolicy": policy.approval,
            "sandbox": policy.sandbox,
        });
        if let Some(model) = request.thread.model_selection.model.as_deref() {
            settings["model"] = json!(model);
        }
        if !request.tool_servers.is_empty() {
            settings["config"] = servers::overrides(&request.tool_servers);
        }
        // Codex persists its threads, so one can be reopened after the
        // app-server, or Meridian itself, restarts.
        let resume = match &previous {
            Some(thread) => Some((thread.codex_id.clone(), thread.memory.reopened())),
            None => request
                .conversation
                .session_id
                .clone()
                .map(|id| (id, Holds::Reopened)),
        };
        let resumed = match resume {
            Some((codex_id, holds)) => {
                let mut params = settings.clone();
                params["threadId"] = json!(codex_id);
                let reply = server.client.request("thread/resume", params);
                match tokio::time::timeout(RESUME_TIMEOUT, reply).await {
                    Ok(Ok(result)) => Some((codex_id, result, holds)),
                    Ok(Err(error)) => {
                        tracing::warn!(%error, "codex thread/resume failed; starting a new thread");
                        None
                    }
                    Err(_) => {
                        tracing::warn!("codex thread/resume timed out; starting a new thread");
                        None
                    }
                }
            }
            None => None,
        };
        let (codex_id, response, holds) = match resumed {
            Some(resumed) => resumed,
            None => {
                let result = server
                    .client
                    .request("thread/start", settings)
                    .await
                    .map_err(|error| server.failure("thread/start failed", error))?;
                let id = result
                    .pointer("/thread/id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        server.failure("thread/start failed", "response missing thread.id")
                    })?;
                (id, result, Holds::Nothing)
            }
        };
        let thread = Arc::new(CodexThread {
            codex_id,
            memory: SessionMemory::new(holds),
            default_model: request
                .thread
                .model_selection
                .model
                .is_none()
                .then(|| response["model"].as_str().map(str::to_owned))
                .flatten(),
            used_plan: Default::default(),
            server,
            turn_lock: Mutex::new(()),
            active: std::sync::Mutex::new(None),
        });
        *current = Some(thread.clone());
        Ok(thread)
    }
}

/// Codex sizes the context by its latest model request; `total` sums every
/// request in the thread and would overstate it.
fn codex_context_usage(usage: &Value) -> Option<ContextUsage> {
    let used = usage.pointer("/last/totalTokens")?.as_u64()?;
    let window = usage.get("modelContextWindow").and_then(Value::as_u64);
    Some(ContextUsage::new(used, window))
}

#[async_trait]
impl ProviderDriver for CodexProvider {
    fn instance_id(&self) -> &str {
        &self.config.instance_id
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: self.config.instance_id.clone(),
            display_name: self.config.display_name.clone(),
            driver: "codex".to_owned(),
            capabilities: ProviderCapabilities {
                interrupt: true,
                steer: true,
                stop_sub_agents: true,
                message_sub_agents: true,
                approvals: true,
                plan_mode: true,
                model_selection: true,
                reasoning: true,
                reasoning_effort: true,
                isolated_prompts: true,
            },
        }
    }

    async fn list_models(&self, _cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        if let Some(models) = self
            .models
            .lock()
            .expect("codex models mutex poisoned")
            .clone()
        {
            return Ok(models);
        }
        let server = self.server().await?;
        let mut models = Vec::new();
        let mut cursor = Value::Null;
        for _ in 0..MAX_MODEL_PAGES {
            let page = server
                .client
                .request("model/list", json!({ "cursor": cursor }))
                .await
                .map_err(|error| server.failure("model/list failed", error))?;
            for model in page
                .get("data")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if model.get("hidden").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let Some(id) = model
                    .get("id")
                    .or_else(|| model.get("model"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                let name = model
                    .get("displayName")
                    .and_then(Value::as_str)
                    .unwrap_or(id);
                let reasoning_efforts = model
                    .get("supportedReasoningEfforts")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|effort| {
                        let id = effort
                            .get("reasoningEffort")
                            .or_else(|| effort.get("id"))
                            .and_then(Value::as_str)?;
                        Some(crate::ReasoningEffortOption {
                            name: None,
                            id: id.to_owned(),
                            description: crate::description_of(effort),
                        })
                    })
                    .collect();
                models.push(ModelOption {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    description: crate::description_of(model),
                    reasoning_efforts,
                    default_reasoning_effort: model
                        .get("defaultReasoningEffort")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    is_default: model.get("isDefault").and_then(Value::as_bool) == Some(true),
                    reasoning_discovery_pending: false,
                });
            }
            cursor = page.get("nextCursor").cloned().unwrap_or(Value::Null);
            if cursor.is_null() {
                break;
            }
        }
        *self.models.lock().expect("codex models mutex poisoned") = Some(models.clone());
        Ok(models)
    }

    async fn start_turn(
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
            // Codex records the input in its thread once it starts the turn.
            turn.binding
                .report(
                    turn.turn_id.is_some(),
                    &thread.memory,
                    &thread.codex_id,
                    &turn.events,
                )
                .await?;
            // What sub-agents report and ask reaches the user only while the
            // turn lasts, so it lasts until the last of them is done.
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

    async fn answer_isolated_prompt(
        &self,
        request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        let server = self.server().await?;
        // Use an empty workspace as well as a read-only sandbox. The model has
        // no project files to inspect even if quoted conversation text tries
        // to redirect it.
        let directory = tempfile::Builder::new()
            .prefix("meridian-prompt-")
            .tempdir()
            .map_err(|error| {
                ProviderError::Runtime(format!("isolated prompt workspace failed: {error}"))
            })?;
        let cwd = directory.path().to_string_lossy().into_owned();
        let mut settings = json!({
            "cwd": cwd,
            // A hidden prompt turn may never write or ask for approval. This
            // bounds prompt-injection damage from quoted conversation text.
            "approvalPolicy": "never",
            "sandbox": "read-only",
            // Prompt threads must never appear in the user's Codex history.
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
        // Isolated replies are short; force the cheapest advertised reasoning level
        // when the model advertises one. Model discovery is local app-server
        // traffic and is cached by the provider.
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

    async fn steer_turn(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        message: &Message,
        attachments: &[crate::ProviderAttachment],
    ) -> Result<SteerDelivery, ProviderError> {
        let Some(thread) = self.threads.get(thread_id).await else {
            return Ok(SteerDelivery::Unavailable);
        };
        let input = turn_input(message, attachments);
        thread.tell(run_id, message.id.as_str(), input).await
    }

    async fn interrupt_turn(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<(), ProviderError> {
        let Some(thread) = self.threads.get(&thread_id).await else {
            return Ok(());
        };
        let (turn_id, sub_agents) = {
            let active = thread.active.lock().expect("codex turn mutex poisoned");
            let Some(active) = active.as_ref().filter(|active| active.run_id == run_id) else {
                return Ok(());
            };
            active.cancel()
        };
        for (sub_agent, turn_id) in sub_agents {
            thread.server.interrupt(sub_agent, turn_id);
        }
        // Without a turn id yet, the turn interrupts itself as soon as
        // `turn/start` answers; see `CodexTurn::adopt_turn_id`.
        if let Some(turn_id) = turn_id {
            thread
                .server
                .client
                .request(
                    "turn/interrupt",
                    json!({ "threadId": thread.codex_id, "turnId": turn_id }),
                )
                .await
                .map_err(|error| thread.server.failure("turn/interrupt failed", error))?;
        }
        Ok(())
    }

    async fn stop_sub_agent(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        self.stop_worker(thread_id, run_id, launch).await
    }

    async fn message_sub_agent(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
        message: SubAgentMessage<'_>,
    ) -> Result<SteerDelivery, ProviderError> {
        self.message_worker(thread_id, run_id, launch, message)
            .await
    }

    async fn close_thread(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        if let Some(thread) = self.threads.remove(&thread_id).await
            && !thread.server.closed()
        {
            thread.server.router.forget(&thread.codex_id);
            let unsubscribe = thread
                .server
                .client
                .request("thread/unsubscribe", json!({ "threadId": thread.codex_id }));
            if let Err(error) = unsubscribe.await {
                tracing::debug!(%error, "codex thread/unsubscribe failed");
            }
        }
        // Held while looking, so a thread that is being opened either counts
        // or starts a server of its own.
        let mut running = self.server.lock().await;
        if self.threads.is_empty()
            && let Some(server) = running.take()
            && let Err(error) = server.child.lock().await.kill().await
        {
            tracing::warn!(%error, "failed to stop codex app-server");
        }
        Ok(())
    }
}

type Outcome = (TerminalRunStatus, Option<String>);

/// Waits until the user stops the turn.
async fn stopped(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|stopped| *stopped).await;
}

struct CodexTurn {
    binding: Binding,
    thread: Arc<CodexThread>,
    input: InputRequests,
    events: mpsc::Sender<ProviderEvent>,
    thread_id: ThreadId,
    run_id: RunId,
    runtime_mode: RuntimeMode,
    approvals: Approvals,
    cancel: watch::Receiver<bool>,
    turn_id: Option<String>,
    stream: ItemStream,
    sub_agents: HashMap<String, SubAgent>,
    last_error: Option<String>,
    /// How the agent itself ended, once it has.
    outcome: Option<Outcome>,
}

impl CodexTurn {
    async fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.events
            .send(event)
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }

    /// Records the Codex turn id. An interrupt that arrived before the id
    /// was known is delivered now.
    fn adopt_turn_id(&mut self, turn_id: &str) {
        if self.turn_id.is_some() {
            return;
        }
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

    /// Gives the agent another message after it was done.
    async fn resume(&mut self, resume: Resume, params: &Value) {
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

    /// Records how the agent itself ended.
    fn answered(&mut self, outcome: Outcome) {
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

    async fn on_notification(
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
                    self.turn_id.get_or_insert_with(|| id.to_owned());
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

/// How a Codex turn ended. `last_error` stands in when the turn itself does
/// not say what went wrong.
fn turn_outcome(turn: &Value, stopped: bool, last_error: Option<String>) -> Outcome {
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
