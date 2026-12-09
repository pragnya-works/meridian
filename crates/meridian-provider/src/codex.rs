//! Native Codex adapter over `codex app-server`.
//!
//! Codex speaks newline-delimited JSON-RPC over stdio, so the ACP transport
//! carries it unchanged. One app-server process serves every Meridian thread
//! of a provider instance, and agent traffic is routed to the owning turn by
//! its Codex thread id.

use async_trait::async_trait;
use meridian_acp::{
    AcpClient, AcpClientEvent, AcpError, AcpEvents, JsonRpcError, StderrTail, spawn_process,
};
use meridian_core::domain::{
    ContextUsage, InteractionMode, Message, PermissionDecision, ProviderRequestKind, RuntimeMode,
    TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::process::Child;
use tokio::sync::{Mutex, mpsc, watch};

use crate::user_input::{InputRequests, Reply as InputReply, codex_form};
use crate::{
    AssistantStream, IsolatedPrompt, ModelOption, PermissionHandler, PermissionRequest,
    ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent,
    ProviderTurnRequest, SteerDelivery, auto_approves, turn_cwd,
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// Command output and tool results are summarized, not streamed, so the
/// event log stays bounded no matter how much a command prints.
const OUTPUT_TAIL_BYTES: usize = 8 * 1024;
const DIFF_BYTES: usize = 64 * 1024;
const MAX_MODEL_PAGES: usize = 20;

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
    threads: Mutex<HashMap<ThreadId, Arc<CodexThread>>>,
    models: std::sync::Mutex<Option<Vec<ModelOption>>>,
}

type Route = mpsc::UnboundedSender<AcpClientEvent>;
type Routes = Arc<std::sync::Mutex<HashMap<String, Route>>>;

struct AppServer {
    client: AcpClient,
    child: Mutex<Child>,
    stderr: StderrTail,
    routes: Routes,
    name: String,
}

impl AppServer {
    fn closed(&self) -> bool {
        self.client.close_reason().is_some()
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

struct CodexThread {
    codex_id: String,
    default_model: Option<String>,
    used_plan: std::sync::atomic::AtomicBool,
    server: Arc<AppServer>,
    turn_lock: Mutex<()>,
    active: std::sync::Mutex<Option<ActiveTurn>>,
}

struct ActiveTurn {
    run_id: RunId,
    turn_id: watch::Sender<Option<String>>,
    cancel: watch::Sender<bool>,
}

/// Unregisters a turn's route and interrupt handle, including on early return.
struct TurnGuard(Arc<CodexThread>);

impl Drop for TurnGuard {
    fn drop(&mut self) {
        if let Ok(mut routes) = self.0.server.routes.lock() {
            routes.remove(&self.0.codex_id);
        }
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
        if let Ok(mut routes) = self.server.routes.lock() {
            routes.remove(&self.codex_id);
        }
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

fn turn_input(message: &Message, attachments: &[crate::ProviderAttachment]) -> Vec<Value> {
    let mut input = vec![json!({
        "type": "text", "text": crate::prompt_text(&message.text, attachments), "text_elements": [],
    })];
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
            threads: Mutex::new(HashMap::new()),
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
        let routes = Routes::default();
        spawn_pump(process.client.clone(), process.events, routes.clone());
        let server = Arc::new(AppServer {
            client: process.client,
            child: Mutex::new(process.child),
            stderr: process.stderr,
            routes,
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
        let mut threads = self.threads.lock().await;
        let previous = threads.get(&request.thread.id).cloned();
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
        // A restarted app-server can reopen a persisted Codex thread, which
        // keeps the agent's conversation history across process crashes.
        let resumed = match &previous {
            Some(thread) => {
                let mut params = settings.clone();
                params["threadId"] = json!(thread.codex_id);
                match server.client.request("thread/resume", params).await {
                    Ok(result) => Some((thread.codex_id.clone(), result)),
                    Err(error) => {
                        tracing::warn!(%error, "codex thread/resume failed; starting a new thread");
                        None
                    }
                }
            }
            None => None,
        };
        let (codex_id, response) = match resumed {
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
                (id, result)
            }
        };
        let thread = Arc::new(CodexThread {
            codex_id,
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
        threads.insert(request.thread.id.clone(), thread.clone());
        Ok(thread)
    }
}

/// Routes app-server traffic to the turn that owns its Codex thread and
/// refuses requests nobody is waiting on, so Codex never blocks on them.
fn spawn_pump(client: AcpClient, mut events: AcpEvents, routes: Routes) {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            let unrouted = match &event {
                AcpClientEvent::Closed { .. } => {
                    let routes = routes.lock().expect("codex routes mutex poisoned");
                    for route in routes.values() {
                        let _ = route.send(event.clone());
                    }
                    None
                }
                AcpClientEvent::Malformed { error } => {
                    tracing::debug!(%error, "ignored malformed codex message");
                    None
                }
                AcpClientEvent::Request { params, .. }
                | AcpClientEvent::Notification { params, .. } => {
                    let route = codex_thread_id(params).and_then(|id| {
                        routes
                            .lock()
                            .expect("codex routes mutex poisoned")
                            .get(id)
                            .cloned()
                    });
                    match route {
                        Some(route) => route.send(event).err().map(|error| error.0),
                        None => Some(event),
                    }
                }
            };
            if let Some(AcpClientEvent::Request { id, method, .. }) = unrouted {
                let _ = client
                    .respond_error(
                        id,
                        JsonRpcError {
                            code: -32603,
                            message: format!("no active Meridian turn to handle {method}"),
                            data: None,
                        },
                    )
                    .await;
            }
        }
    });
}

/// Codex sizes the context by its latest model request; `total` sums every
/// request in the thread and would overstate it.
fn codex_context_usage(usage: &Value) -> Option<ContextUsage> {
    let used = usage.pointer("/last/totalTokens")?.as_u64()?;
    let window = usage.get("modelContextWindow").and_then(Value::as_u64);
    Some(ContextUsage::new(used, window))
}

fn codex_thread_id(params: &Value) -> Option<&str> {
    params
        .get("threadId")
        .or_else(|| params.pointer("/thread/id"))
        .and_then(Value::as_str)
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
                            description: effort
                                .get("description")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                        })
                    })
                    .collect();
                models.push(ModelOption {
                    id: id.to_owned(),
                    name: name.to_owned(),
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
        let (route, mut inbox) = mpsc::unbounded_channel();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        thread
            .server
            .routes
            .lock()
            .expect("codex routes mutex poisoned")
            .insert(thread.codex_id.clone(), route);
        *thread.active.lock().expect("codex turn mutex poisoned") = Some(ActiveTurn {
            run_id: request.run.id.clone(),
            turn_id: watch::Sender::new(None),
            cancel: cancel_tx,
        });
        let _guard = TurnGuard(thread.clone());

        let mut turn = CodexTurn {
            thread: thread.clone(),
            input: InputRequests::new(&request, events.clone(), cancel_rx.clone()),
            events,
            thread_id: request.thread.id.clone(),
            run_id: request.run.id.clone(),
            runtime_mode: request.thread.runtime_mode.clone(),
            permission_handler: request.permission_handler.clone(),
            cancel: cancel_rx,
            turn_id: None,
            items: HashMap::new(),
            plan: None,
            last_error: None,
        };
        turn.emit(ProviderEvent::TurnStarted {
            thread_id: turn.thread_id.clone(),
            run_id: turn.run_id.clone(),
        })
        .await?;

        let policy = Policy::for_mode(&request.thread.runtime_mode);
        let mut params = json!({
            "threadId": thread.codex_id,
            "input": turn_input(&request.prompt, &request.attachments),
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

        let start = thread.server.client.request("turn/start", params);
        tokio::pin!(start);
        let mut start_answered = false;
        let (status, error) = loop {
            tokio::select! {
                biased;
                event = inbox.recv() => match event {
                    Some(event) => {
                        if let Some(outcome) = turn.handle(event).await? {
                            break outcome;
                        }
                    }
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
            }
        };
        turn.settle_open_items(status).await?;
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
        let (route, mut inbox) = mpsc::unbounded_channel();
        server
            .routes
            .lock()
            .expect("codex routes mutex poisoned")
            .insert(codex_id.clone(), route);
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
        let Some(thread) = self.threads.lock().await.get(thread_id).cloned() else {
            return Ok(SteerDelivery::Unavailable);
        };
        let Some(mut turn_id) = thread
            .active
            .lock()
            .expect("codex turn mutex poisoned")
            .as_ref()
            .filter(|active| active.run_id == *run_id && !*active.cancel.borrow())
            .map(|active| active.turn_id.subscribe())
        else {
            return Ok(SteerDelivery::Unavailable);
        };
        let expected = match tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            turn_id.wait_for(Option::is_some),
        )
        .await
        {
            Ok(Ok(id)) => id.clone().expect("turn id is present"),
            _ => return Ok(SteerDelivery::Unavailable),
        };
        let params = json!({
            "threadId": thread.codex_id,
            "expectedTurnId": expected,
            "clientUserMessageId": message.id,
            "input": turn_input(message, attachments),
        });
        match tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            thread.server.client.request("turn/steer", params),
        )
        .await
        {
            Ok(Ok(result))
                if result.get("turnId").and_then(Value::as_str) == Some(expected.as_str()) =>
            {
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
            _ => Err(ProviderError::Runtime(
                "Codex did not confirm whether it received the steering message.".into(),
            )),
        }
    }

    async fn interrupt_turn(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<(), ProviderError> {
        let Some(thread) = self.threads.lock().await.get(&thread_id).cloned() else {
            return Ok(());
        };
        let turn_id = {
            let active = thread.active.lock().expect("codex turn mutex poisoned");
            let Some(active) = active.as_ref().filter(|active| active.run_id == run_id) else {
                return Ok(());
            };
            active.cancel.send_replace(true);
            active.turn_id.borrow().clone()
        };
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

    async fn close_thread(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        let mut threads = self.threads.lock().await;
        if let Some(thread) = threads.remove(&thread_id)
            && !thread.server.closed()
        {
            let unsubscribe = thread
                .server
                .client
                .request("thread/unsubscribe", json!({ "threadId": thread.codex_id }));
            if let Err(error) = unsubscribe.await {
                tracing::debug!(%error, "codex thread/unsubscribe failed");
            }
        }
        if threads.is_empty()
            && let Some(server) = self.server.lock().await.take()
            && let Err(error) = server.child.lock().await.kill().await
        {
            tracing::warn!(%error, "failed to stop codex app-server");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReasoningSource {
    Summary,
    Raw,
}

enum Tracked {
    Message {
        id: MessageId,
        streamed: usize,
        timing: AssistantStream,
    },
    Item {
        id: TurnItemId,
        kind: TurnItemKind,
        open: bool,
        source: Option<ReasoningSource>,
        payload: Option<Value>,
    },
}

type Outcome = (TerminalRunStatus, Option<String>);

struct CodexTurn {
    thread: Arc<CodexThread>,
    input: InputRequests,
    events: mpsc::Sender<ProviderEvent>,
    thread_id: ThreadId,
    run_id: RunId,
    runtime_mode: RuntimeMode,
    permission_handler: Arc<dyn PermissionHandler>,
    cancel: watch::Receiver<bool>,
    turn_id: Option<String>,
    items: HashMap<String, Tracked>,
    plan: Option<TurnItemId>,
    last_error: Option<String>,
}

impl CodexTurn {
    async fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.events
            .send(event)
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }

    #[expect(clippy::too_many_arguments, reason = "wire fields")]
    fn update(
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
            kind,
            status,
            title,
            text,
            payload,
            append_text,
        }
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
            let client = self.thread.server.client.clone();
            let params = json!({ "threadId": self.thread.codex_id, "turnId": turn_id });
            tokio::spawn(async move {
                if let Err(error) = client.request("turn/interrupt", params).await {
                    tracing::warn!(%error, "codex turn/interrupt failed");
                }
            });
        }
    }

    async fn handle(&mut self, event: AcpClientEvent) -> Result<Option<Outcome>, ProviderError> {
        match event {
            AcpClientEvent::Notification {
                method,
                params,
                received_at,
                ..
            } => self.on_notification(&method, params, received_at).await,
            AcpClientEvent::Request { id, method, params } => {
                self.on_request(id, &method, params).await?;
                Ok(None)
            }
            AcpClientEvent::Closed { reason } => Err(self
                .thread
                .server
                .failure("app-server exited during turn", reason)),
            AcpClientEvent::Malformed { .. } => Ok(None),
        }
    }

    async fn on_notification(
        &mut self,
        method: &str,
        params: Value,
        received_at: Instant,
    ) -> Result<Option<Outcome>, ProviderError> {
        if let (Some(theirs), Some(ours)) = (
            params.get("turnId").and_then(Value::as_str),
            self.turn_id.as_deref(),
        ) && theirs != ours
        {
            return Ok(None);
        }
        let item_id = params.get("itemId").and_then(Value::as_str).unwrap_or("");
        let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
        match method {
            "serverRequest/resolved" => self.input.withdraw(&params["requestId"]).await?,
            "turn/started" => {
                if let Some(turn_id) = params.pointer("/turn/id").and_then(Value::as_str) {
                    self.adopt_turn_id(turn_id);
                }
            }
            "item/started" => self.on_item(&params["item"], false).await?,
            "item/completed" => self.on_item(&params["item"], true).await?,
            "item/agentMessage/delta" => {
                self.message_suffix(item_id, delta, Some(received_at))
                    .await?
            }
            "item/reasoning/summaryTextDelta" => {
                self.reasoning_text(item_id, delta, ReasoningSource::Summary)
                    .await?
            }
            "item/reasoning/textDelta" => {
                self.reasoning_text(item_id, delta, ReasoningSource::Raw)
                    .await?
            }
            "item/reasoning/summaryPartAdded" => {
                if let Some(Tracked::Item {
                    source: Some(ReasoningSource::Summary),
                    ..
                }) = self.items.get(item_id)
                {
                    self.reasoning_text(item_id, "\n\n", ReasoningSource::Summary)
                        .await?;
                }
            }
            "item/plan/delta" => {
                let id = self.track(item_id, TurnItemKind::ProposedPlan);
                self.emit(self.update(
                    id,
                    TurnItemKind::ProposedPlan,
                    TurnItemStatus::Streaming,
                    Some("Proposed plan".to_owned()),
                    Some(delta.to_owned()),
                    None,
                    true,
                ))
                .await?;
            }
            "turn/plan/updated" => self.on_plan(&params).await?,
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
                    return Ok(None);
                }
                if let Some(id) = id {
                    self.turn_id.get_or_insert_with(|| id.to_owned());
                }
                return Ok(Some(self.outcome(turn)));
            }
            _ => {}
        }
        Ok(None)
    }

    fn outcome(&mut self, turn: &Value) -> Outcome {
        let error = turn
            .pointer("/error/message")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| self.last_error.take());
        match turn.get("status").and_then(Value::as_str) {
            Some("completed") => (TerminalRunStatus::Completed, None),
            Some("interrupted") if *self.cancel.borrow() => (TerminalRunStatus::Interrupted, None),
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

    fn track(&mut self, codex_id: &str, kind: TurnItemKind) -> TurnItemId {
        let tracked = self
            .items
            .entry(codex_id.to_owned())
            .or_insert_with(|| Tracked::Item {
                id: TurnItemId::new(),
                kind,
                open: true,
                source: None,
                payload: None,
            });
        match tracked {
            Tracked::Item { id, .. } => id.clone(),
            Tracked::Message { .. } => TurnItemId::new(),
        }
    }

    /// Emits the part of an agent message not yet streamed. Completed items
    /// carry the full text, which covers servers that skip deltas.
    async fn message_suffix(
        &mut self,
        codex_id: &str,
        text: &str,
        received_at: Option<Instant>,
    ) -> Result<(), ProviderError> {
        let tracked = self
            .items
            .entry(codex_id.to_owned())
            .or_insert_with(|| Tracked::Message {
                id: MessageId::new(),
                streamed: 0,
                timing: AssistantStream::default(),
            });
        let Tracked::Message {
            id,
            streamed,
            timing,
        } = tracked
        else {
            return Ok(());
        };
        let chunk = if received_at.is_some() {
            text
        } else {
            text.get(*streamed..).unwrap_or("")
        };
        if chunk.is_empty() {
            return Ok(());
        }
        *streamed += chunk.len();
        let event = ProviderEvent::AssistantDelta {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            message_id: id.clone(),
            text: chunk.to_owned(),
            stream_timing: received_at.map(|at| timing.record(at, chunk.len())),
        };
        self.emit(event).await
    }

    /// Codex may stream both a reasoning summary and raw reasoning for the
    /// same item; the first stream seen is kept so text is not duplicated.
    /// Deltas after the item completed are dropped so it is not reopened.
    async fn reasoning_text(
        &mut self,
        codex_id: &str,
        delta: &str,
        source: ReasoningSource,
    ) -> Result<(), ProviderError> {
        let id = self.track(codex_id, TurnItemKind::Reasoning);
        if let Some(Tracked::Item {
            source: kept, open, ..
        }) = self.items.get_mut(codex_id)
            && (!*open || *kept.get_or_insert(source) != source)
        {
            return Ok(());
        }
        if delta.is_empty() {
            return Ok(());
        }
        self.emit(self.update(
            id,
            TurnItemKind::Reasoning,
            TurnItemStatus::Streaming,
            None,
            Some(delta.to_owned()),
            None,
            true,
        ))
        .await
    }

    async fn on_item(&mut self, item: &Value, completed: bool) -> Result<(), ProviderError> {
        let Some(codex_id) = item.get("id").and_then(Value::as_str) else {
            return Ok(());
        };
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        let done = if completed {
            TurnItemStatus::Completed
        } else {
            TurnItemStatus::Streaming
        };
        match kind {
            "userMessage" | "hookPrompt" => Ok(()),
            "agentMessage" => {
                let text = item.get("text").and_then(Value::as_str).unwrap_or("");
                self.message_suffix(codex_id, text, None).await
            }
            "reasoning" => {
                let id = self.track(codex_id, TurnItemKind::Reasoning);
                let text = completed.then(|| reasoning_summary(item)).flatten();
                self.close(codex_id, completed);
                self.emit(self.update(id, TurnItemKind::Reasoning, done, None, text, None, false))
                    .await
            }
            "plan" => {
                let id = self.track(codex_id, TurnItemKind::ProposedPlan);
                let text = completed
                    .then(|| item.get("text").and_then(Value::as_str))
                    .flatten()
                    .map(str::to_owned);
                self.close(codex_id, completed);
                self.emit(self.update(
                    id,
                    TurnItemKind::ProposedPlan,
                    done,
                    Some("Proposed plan".to_owned()),
                    text,
                    None,
                    false,
                ))
                .await
            }
            "contextCompaction" => {
                let id = self.track(codex_id, TurnItemKind::Notification);
                self.close(codex_id, completed);
                let title = if completed {
                    "Context compacted"
                } else {
                    "Compacting context"
                };
                self.emit(self.update(
                    id,
                    TurnItemKind::Notification,
                    done,
                    Some(title.to_owned()),
                    None,
                    None,
                    false,
                ))
                .await
            }
            _ => {
                let id = self.track(codex_id, TurnItemKind::ToolCall);
                let summary = ToolSummary::from_item(kind, item, completed);
                if let Some(Tracked::Item { payload, .. }) = self.items.get_mut(codex_id) {
                    *payload = Some(summary.payload.clone());
                }
                self.close(codex_id, completed);
                self.emit(self.update(
                    id,
                    TurnItemKind::ToolCall,
                    summary.status,
                    Some(summary.title),
                    summary.text,
                    Some(summary.payload),
                    false,
                ))
                .await
            }
        }
    }

    fn close(&mut self, codex_id: &str, completed: bool) {
        if completed && let Some(Tracked::Item { open, .. }) = self.items.get_mut(codex_id) {
            *open = false;
        }
    }

    /// Items Codex never completed (for example after an interrupt) are
    /// closed so clients do not show them as running forever.
    async fn settle_open_items(&mut self, status: TerminalRunStatus) -> Result<(), ProviderError> {
        let item_status = match status {
            TerminalRunStatus::Completed => TurnItemStatus::Completed,
            TerminalRunStatus::Failed => TurnItemStatus::Failed,
            _ => TurnItemStatus::Cancelled,
        };
        let open = self
            .items
            .values_mut()
            .filter_map(|tracked| match tracked {
                Tracked::Item { id, kind, open, .. } if *open => {
                    *open = false;
                    Some((id.clone(), kind.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        for (id, kind) in open {
            self.emit(self.update(id, kind, item_status.clone(), None, None, None, false))
                .await?;
        }
        Ok(())
    }

    async fn on_plan(&mut self, params: &Value) -> Result<(), ProviderError> {
        let entries = params
            .get("plan")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|step| {
                let status = match step.get("status").and_then(Value::as_str) {
                    Some("completed") => "completed",
                    Some("inProgress") => "in_progress",
                    _ => "pending",
                };
                json!({
                    "content": step.get("step").and_then(Value::as_str).unwrap_or(""),
                    "status": status,
                })
            })
            .collect::<Vec<_>>();
        let text = entries
            .iter()
            .map(|entry| {
                let mark = match entry["status"].as_str() {
                    Some("completed") => "[x]",
                    Some("in_progress") => "[~]",
                    _ => "[ ]",
                };
                format!("{mark} {}", entry["content"].as_str().unwrap_or(""))
            })
            .collect::<Vec<_>>()
            .join("\n");
        let id = self.plan.get_or_insert_with(TurnItemId::new).clone();
        let payload = json!({
            "entries": entries,
            "explanation": params.get("explanation").cloned().unwrap_or(Value::Null),
        });
        self.emit(self.update(
            id,
            TurnItemKind::Plan,
            TurnItemStatus::Streaming,
            Some("Plan".to_owned()),
            Some(text),
            Some(payload),
            false,
        ))
        .await
    }

    async fn on_request(
        &mut self,
        id: Value,
        method: &str,
        params: Value,
    ) -> Result<(), ProviderError> {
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
                let paths = self.file_change_paths(&params);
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
                let matches_turn = self
                    .turn_id
                    .as_ref()
                    .is_none_or(|turn| params["turnId"].as_str() == Some(turn));
                let form = matches_turn.then(|| codex_form(&params)).flatten();
                return self
                    .input
                    .open(
                        &self.thread.server.client,
                        id,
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
            self.tracked_payload(&params)
                .and_then(|payload| payload.get("changes").cloned()),
        ) {
            fields.insert("changes".to_owned(), changes);
        }
        let request_id = RuntimeRequestId::new();
        self.emit(ProviderEvent::PermissionRequested {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            request_id: request_id.clone(),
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

    fn tracked_payload(&self, params: &Value) -> Option<&Value> {
        let item_id = params.get("itemId").and_then(Value::as_str)?;
        match self.items.get(item_id)? {
            Tracked::Item { payload, .. } => payload.as_ref(),
            Tracked::Message { .. } => None,
        }
    }

    fn file_change_paths(&self, params: &Value) -> Vec<String> {
        self.tracked_payload(params)
            .and_then(|payload| payload.get("changes"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|change| change.get("path").and_then(Value::as_str))
            .map(str::to_owned)
            .collect()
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

fn reasoning_summary(item: &Value) -> Option<String> {
    let join = |key: &str| {
        let text = item
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n\n");
        (!text.is_empty()).then_some(text)
    };
    join("summary").or_else(|| join("content"))
}

struct ToolSummary {
    title: String,
    text: Option<String>,
    status: TurnItemStatus,
    payload: Value,
}

impl ToolSummary {
    fn from_item(kind: &str, item: &Value, completed: bool) -> Self {
        let status = match item.get("status").and_then(Value::as_str) {
            Some("inProgress") => TurnItemStatus::Streaming,
            Some("completed") => TurnItemStatus::Completed,
            Some("failed") => TurnItemStatus::Failed,
            Some("declined") => TurnItemStatus::Cancelled,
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
                    .map(|change| {
                        json!({
                            "path": change.get("path").cloned().unwrap_or(Value::Null),
                            "kind": change.pointer("/kind/type").cloned().unwrap_or(Value::Null),
                            "diff": head(change.get("diff").and_then(Value::as_str).unwrap_or(""), DIFF_BYTES),
                        })
                    })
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
            "collabAgentToolCall" => (
                "Delegate to agent".to_owned(),
                item.get("prompt")
                    .and_then(Value::as_str)
                    .map(|prompt| head(prompt, OUTPUT_TAIL_BYTES)),
                pick(&["tool", "model", "receiverThreadIds"]),
                "other",
            ),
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

    #[test]
    fn output_truncation_respects_char_boundaries() {
        let text = "é".repeat(10);
        assert!(tail(&text, 5).ends_with("éé"));
        assert!(head(&text, 5).starts_with("éé"));
        assert_eq!(title_case("imageGeneration"), "Image generation");
    }
}
