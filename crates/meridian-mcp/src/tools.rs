use super::{McpServer, optional_string, required_string, success};
use meridian_core::domain::{InteractionMode, ModelSelection};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, StoredEvent};
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Duration, timeout};

impl McpServer {
    pub(super) async fn call_tool(&self, id: Value, params: Value) -> Value {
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
        serde_json::to_value(state.without_rewound()).map_err(|error| error.to_string())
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
        let events = self.runtime.subscribe_events();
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

        let finished = timeout(
            Duration::from_millis(timeout_ms),
            self.until_ended(events, &thread_id, &run_id),
        )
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
            "thread": state.without_rewound(),
        }))
    }

    async fn until_ended(
        &self,
        mut events: Receiver<Vec<StoredEvent>>,
        thread_id: &ThreadId,
        run_id: &RunId,
    ) -> Result<(), String> {
        loop {
            match events.recv().await {
                Ok(batch) => {
                    let ended = batch.iter().any(|stored| {
                        matches!(&stored.event.kind, DomainEventKind::RunUpdated { run }
                            if run.id == *run_id && run.status.is_terminal())
                    });
                    if ended {
                        return Ok(());
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    if self.run_state(thread_id, run_id).await?.0 {
                        return Ok(());
                    }
                }
                Err(RecvError::Closed) => return Err("event stream closed".to_owned()),
            }
        }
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
