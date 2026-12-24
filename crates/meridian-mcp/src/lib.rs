//! Model Context Protocol server for orchestrating Meridian threads.

mod lines;
#[cfg(unix)]
pub mod sharing;

use lines::{Lines, failure, not_json, request_id, write_line};

use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{Duration, timeout};

pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

pub struct McpServer {
    runtime: Runtime,
    max_access: RuntimeMode,
}

impl McpServer {
    /// Serves tools that work with threads up to `max_access`. The client is
    /// usually an agent, which could otherwise get around its own limits by
    /// having a freer thread do the work.
    pub fn new(runtime: Runtime, max_access: RuntimeMode) -> Self {
        Self {
            runtime,
            max_access,
        }
    }

    /// Refuses access above what this client was given.
    fn check_access(&self, mode: &RuntimeMode) -> Result<(), String> {
        if mode.exceeds(Some(&self.max_access)) {
            return Err(format!(
                "{} access is above this connection's limit of {}. The user sets the limit with `meridian mcp --max-access`.",
                access_name(mode),
                access_name(&self.max_access),
            ));
        }
        Ok(())
    }

    /// Refuses to put a thread to work that has more access than this client.
    async fn check_thread(&self, thread_id: &ThreadId) -> Result<(), String> {
        let state = self
            .runtime
            .load_thread(thread_id.clone())
            .await
            .map_err(|error| error.to_string())?;
        // The command itself reports a thread that does not exist.
        state
            .thread
            .map_or(Ok(()), |thread| self.check_access(&thread.runtime_mode))
    }

    /// Whether a run has ended, and whether it waits for the user.
    async fn run_state(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
    ) -> Result<(bool, bool), String> {
        let state = self
            .runtime
            .load_thread(thread_id.clone())
            .await
            .map_err(|error| error.to_string())?;
        let ended = state
            .runs
            .iter()
            .any(|run| run.id == *run_id && run.status.is_terminal());
        let asks = state.runtime_requests.iter().any(|request| {
            request.run_id.as_ref() == Some(run_id) && request.resolved_at.is_none()
        });
        Ok((ended, asks))
    }

    /// Answers requests from `reader` until it ends.
    pub async fn serve<R, W>(&self, reader: R, mut writer: W) -> Result<(), McpError>
    where
        R: AsyncRead + Send + Unpin,
        W: AsyncWrite + Send + Unpin,
    {
        let mut lines = Lines::new(reader);
        while let Some(line) = lines.next().await? {
            self.process_line(&line, &mut writer).await?;
        }
        Ok(())
    }

    async fn process_line<W>(&self, line: &[u8], writer: &mut W) -> Result<(), McpError>
    where
        W: AsyncWrite + Send + Unpin,
    {
        let message: Value = match serde_json::from_slice(line) {
            Ok(message) => message,
            Err(_) => return write_line(writer, &not_json()).await,
        };
        let Some(id) = request_id(&message) else {
            return Ok(());
        };
        let method = message["method"].as_str().unwrap_or_default();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let response = match method {
            "initialize" => success(
                id,
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "meridian", "version": env!("CARGO_PKG_VERSION") }
                }),
            ),
            "ping" => success(id, json!({})),
            "tools/list" => success(id, json!({ "tools": tool_definitions(&self.max_access) })),
            "tools/call" => self.call_tool(id, params).await,
            _ => failure(id, -32601, &format!("method not found: {method}")),
        };
        write_line(writer, &response).await
    }

    async fn call_tool(&self, id: Value, params: Value) -> Value {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let result = match name {
            "meridian_project_create" => self.project_create(arguments).await,
            "meridian_thread_create" => self.thread_create(arguments).await,
            "meridian_thread_list" => self.thread_list().await,
            "meridian_thread_read" => self.thread_read(arguments).await,
            "meridian_message_send" => self.message_send(arguments).await,
            "meridian_message_steer" => self.message_steer(arguments).await,
            "meridian_queue_steer" => self.queue_steer(arguments).await,
            "meridian_run_interrupt" => self.run_interrupt(arguments).await,
            "meridian_queue_resume" => self.queue_resume(arguments).await,
            "meridian_queue_edit" => self.queue_edit(arguments).await,
            _ => Err(format!("unknown tool: {name}")),
        };
        match result {
            Ok(value) => success(
                id,
                json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()) }],
                    "structuredContent": value
                }),
            ),
            Err(error) => success(
                id,
                json!({
                    "content": [{ "type": "text", "text": error }],
                    "isError": true
                }),
            ),
        }
    }

    async fn project_create(&self, arguments: Value) -> Result<Value, String> {
        let title = required_string(&arguments, "title")?;
        let workspace_root = required_string(&arguments, "workspaceRoot")?;
        let project_id = ProjectId::new();
        self.runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title,
                workspace_root,
            })
            .await
            .map_err(|error| error.to_string())?;
        Ok(json!({ "projectId": project_id }))
    }

    async fn thread_create(&self, arguments: Value) -> Result<Value, String> {
        let project_id = ProjectId::parse(required_string(&arguments, "projectId")?)
            .map_err(|error| error.to_string())?;
        let title = required_string(&arguments, "title")?;
        let provider_instance_id = optional_string(&arguments, "providerInstanceId")
            .unwrap_or_else(|| "replay".to_owned());
        let model = optional_string(&arguments, "model");
        let runtime_mode = match arguments.get("runtimeMode") {
            None | Some(Value::Null) => self.max_access.clone(),
            Some(mode) => serde_json::from_value(mode.clone())
                .map_err(|_| format!("unknown runtimeMode: {mode}"))?,
        };
        self.check_access(&runtime_mode)?;
        let initial_message =
            optional_string(&arguments, "initialMessage").map(|text| MessageInput {
                message_id: MessageId::new(),
                text,
                attachments: vec![],
                output_schema: None,
            });
        let thread_id = ThreadId::new();
        let access = runtime_mode.clone();
        self.runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title,
                model_selection: ModelSelection {
                    provider_instance_id,
                    model,
                    options: Default::default(),
                },
                runtime_mode,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message,
            })
            .await
            .map_err(|error| error.to_string())?;
        Ok(json!({ "threadId": thread_id, "runtimeMode": access }))
    }

    async fn thread_list(&self) -> Result<Value, String> {
        let threads = self
            .runtime
            .list_threads()
            .await
            .map_err(|error| error.to_string())?;
        Ok(json!({ "threads": threads }))
    }

    async fn thread_read(&self, arguments: Value) -> Result<Value, String> {
        let thread_id = ThreadId::parse(required_string(&arguments, "threadId")?)
            .map_err(|error| error.to_string())?;
        let state = self
            .runtime
            .load_thread(thread_id)
            .await
            .map_err(|error| error.to_string())?;
        serde_json::to_value(state).map_err(|error| error.to_string())
    }

    async fn message_send(&self, arguments: Value) -> Result<Value, String> {
        let thread_id = ThreadId::parse(required_string(&arguments, "threadId")?)
            .map_err(|error| error.to_string())?;
        let text = required_string(&arguments, "text")?;
        let wait = arguments
            .get("wait")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let timeout_ms = arguments
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(45_000)
            .min(45_000);
        self.check_thread(&thread_id).await?;
        let message_id = MessageId::new();
        let mut events = self.runtime.subscribe_events();
        self.runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: thread_id.clone(),
                message_id: message_id.clone(),
                text,
            })
            .await
            .map_err(|error| error.to_string())?;
        if !wait {
            return Ok(json!({ "threadId": thread_id, "messageId": message_id, "accepted": true }));
        }
        let created_state = self
            .runtime
            .load_thread(thread_id.clone())
            .await
            .map_err(|error| error.to_string())?;
        let run_id = created_state
            .runs
            .iter()
            .find(|run| run.trigger_message_id.as_ref() == Some(&message_id))
            .map(|run| run.id.clone())
            .ok_or_else(|| "dispatched run missing from projection".to_owned())?;

        let finished = timeout(Duration::from_millis(timeout_ms), async {
            loop {
                match events.recv().await {
                    Ok(batch) => {
                        let completed = batch.iter().any(|stored| match &stored.event.kind {
                            DomainEventKind::RunUpdated { run } => {
                                run.id == run_id && run.status.is_terminal()
                            }
                            _ => false,
                        });
                        if completed {
                            return Ok::<(), String>(());
                        }
                    }
                    // The run may have ended among the events that were missed.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if self.run_state(&thread_id, &run_id).await?.0 {
                            return Ok(());
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        return Err("event stream closed".to_owned());
                    }
                }
            }
        })
        .await;
        let Ok(finished) = finished else {
            return Err(if self.run_state(&thread_id, &run_id).await?.1 {
                "timed out: the run is waiting for the user's approval or answer in Meridian"
            } else {
                "timed out waiting for run completion"
            }
            .to_owned());
        };
        finished?;
        let state = self
            .runtime
            .load_thread(thread_id.clone())
            .await
            .map_err(|error| error.to_string())?;
        Ok(json!({
            "threadId": thread_id,
            "messageId": message_id,
            "completed": true,
            "thread": state,
        }))
    }

    async fn message_steer(&self, arguments: Value) -> Result<Value, String> {
        let thread_id = ThreadId::parse(required_string(&arguments, "threadId")?)
            .map_err(|error| error.to_string())?;
        let run_id = RunId::parse(required_string(&arguments, "runId")?)
            .map_err(|error| error.to_string())?;
        let text = required_string(&arguments, "text")?;
        self.check_thread(&thread_id).await?;
        let message_id = MessageId::new();
        self.runtime
            .steer_message(
                DispatchMessageInput {
                    thread_id: thread_id.clone(),
                    message_id: message_id.clone(),
                    text,
                },
                run_id,
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(json!({ "threadId": thread_id, "messageId": message_id, "accepted": true }))
    }

    async fn queue_steer(&self, arguments: Value) -> Result<Value, String> {
        let thread_id = ThreadId::parse(required_string(&arguments, "threadId")?)
            .map_err(|error| error.to_string())?;
        let run_id = RunId::parse(required_string(&arguments, "runId")?)
            .map_err(|error| error.to_string())?;
        let target_run_id = RunId::parse(required_string(&arguments, "targetRunId")?)
            .map_err(|error| error.to_string())?;
        self.check_thread(&thread_id).await?;
        self.runtime
            .steer_queued_run(thread_id, run_id, target_run_id)
            .await
            .map_err(|error| error.to_string())?;
        Ok(json!({ "accepted": true }))
    }

    async fn run_interrupt(&self, arguments: Value) -> Result<Value, String> {
        let thread_id = ThreadId::parse(required_string(&arguments, "threadId")?)
            .map_err(|error| error.to_string())?;
        let run_id = RunId::parse(required_string(&arguments, "runId")?)
            .map_err(|error| error.to_string())?;
        self.runtime
            .interrupt_run(thread_id, run_id)
            .await
            .map_err(|error| error.to_string())?;
        Ok(json!({ "accepted": true }))
    }

    async fn queue_edit(&self, arguments: Value) -> Result<Value, String> {
        let thread_id = ThreadId::parse(required_string(&arguments, "threadId")?)
            .map_err(|error| error.to_string())?;
        let run_id = RunId::parse(required_string(&arguments, "runId")?)
            .map_err(|error| error.to_string())?;
        let text = arguments
            .get("text")
            .and_then(Value::as_str)
            .ok_or("missing required string argument `text`")?
            .to_owned();
        self.check_thread(&thread_id).await?;
        self.runtime
            .edit_queued_run(thread_id, run_id, text)
            .await
            .map_err(|error| error.to_string())?;
        Ok(json!({ "accepted": true }))
    }

    async fn queue_resume(&self, arguments: Value) -> Result<Value, String> {
        let thread_id = ThreadId::parse(required_string(&arguments, "threadId")?)
            .map_err(|error| error.to_string())?;
        self.check_thread(&thread_id).await?;
        self.runtime
            .resume_queue(thread_id)
            .await
            .map_err(|error| error.to_string())?;
        Ok(json!({ "accepted": true }))
    }
}

fn success(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn required_string(arguments: &Value, key: &str) -> Result<String, String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("missing required string argument `{key}`"))
}

fn optional_string(arguments: &Value, key: &str) -> Option<String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

const ACCESS: [RuntimeMode; 4] = [
    RuntimeMode::ApprovalRequired,
    RuntimeMode::AutoAcceptEdits,
    RuntimeMode::Auto,
    RuntimeMode::FullAccess,
];

/// How a mode is written in tool arguments and on the command line.
pub fn access_name(mode: &RuntimeMode) -> String {
    let name = serde_json::to_value(mode).unwrap_or_default();
    name.as_str().unwrap_or_default().to_owned()
}

fn tool_definitions(max_access: &RuntimeMode) -> Value {
    let allowed = ACCESS
        .iter()
        .filter(|mode| !mode.exceeds(Some(max_access)))
        .collect::<Vec<_>>();
    json!([
        {
            "name": "meridian_project_create",
            "description": "Create a Meridian project rooted at a workspace directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "workspaceRoot": { "type": "string", "description": "Absolute workspace path" }
                },
                "required": ["title", "workspaceRoot"]
            }
        },
        {
            "name": "meridian_thread_create",
            "description": "Create an agent thread in a project, optionally with an initial prompt.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "title": { "type": "string" },
                    "providerInstanceId": { "type": "string" },
                    "model": { "type": "string" },
                    "runtimeMode": {
                        "type": "string",
                        "enum": allowed,
                        "description": "What the agent may do without asking the user. Defaults to the most this connection allows."
                    },
                    "initialMessage": { "type": "string" }
                },
                "required": ["projectId", "title"]
            }
        },
        {
            "name": "meridian_thread_list",
            "description": "List Meridian threads.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "meridian_thread_read",
            "description": "Read the projected state of a thread, including messages, runs, and activity.",
            "inputSchema": {
                "type": "object",
                "properties": { "threadId": { "type": "string" } },
                "required": ["threadId"]
            }
        },
        {
            "name": "meridian_message_send",
            "description": "Send a user message to a thread. When wait is true, wait for the run to reach a terminal state, up to 45 seconds.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "threadId": { "type": "string" },
                    "text": { "type": "string" },
                    "wait": { "type": "boolean" },
                    "timeoutMs": { "type": "number", "maximum": 45000 }
                },
                "required": ["threadId", "text"]
            }
        },
        {
            "name": "meridian_message_steer",
            "description": "Send a user message into a running turn so the agent changes course without starting over. If the agent cannot take it now, the message is queued as the next turn.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "threadId": { "type": "string" },
                    "runId": { "type": "string", "description": "The running turn to steer" },
                    "text": { "type": "string" }
                },
                "required": ["threadId", "runId", "text"]
            }
        },
        {
            "name": "meridian_queue_steer",
            "description": "Send a queued message into the running turn now instead of waiting for it to finish.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "threadId": { "type": "string" },
                    "runId": { "type": "string", "description": "The queued message's run" },
                    "targetRunId": { "type": "string", "description": "The running turn to steer" }
                },
                "required": ["threadId", "runId", "targetRunId"]
            }
        },
        {
            "name": "meridian_run_interrupt",
            "description": "Interrupt a running turn or cancel a queued message.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "threadId": { "type": "string" },
                    "runId": { "type": "string" }
                },
                "required": ["threadId", "runId"]
            }
        },
        {
            "name": "meridian_queue_edit",
            "description": "Replace the text of a queued message before it is sent to the agent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "threadId": { "type": "string" },
                    "runId": { "type": "string" },
                    "text": { "type": "string" }
                },
                "required": ["threadId", "runId", "text"]
            }
        },
        {
            "name": "meridian_queue_resume",
            "description": "Resume a thread's paused queue.",
            "inputSchema": {
                "type": "object",
                "properties": { "threadId": { "type": "string" } },
                "required": ["threadId"]
            }
        }
    ])
}
