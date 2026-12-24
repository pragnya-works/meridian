use meridian_core::domain::{AssistantStreamTiming, Message, TurnItemKind};
use meridian_core::ids::{MessageId, RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_core::user_input::{
    Answers, InputStatus, Question, QuestionForm, QuestionOption, TextAnswer,
};
use meridian_provider::{
    ModelOption, ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError,
    ProviderEvent, ProviderTurnRequest, ReplayProvider, SteerDelivery,
};
use std::sync::Mutex;
use tokio::sync::{mpsc, oneshot};

pub(super) struct GatedProvider {
    pub(super) finish_reply: Mutex<Option<oneshot::Receiver<()>>>,
    pub(super) discovery: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

#[async_trait::async_trait]
impl ProviderDriver for GatedProvider {
    fn instance_id(&self) -> &str {
        "replay"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ReplayProvider::default().descriptor()
    }

    async fn list_models(&self, cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        ReplayProvider::default().list_models(cwd).await
    }

    async fn models_for_selection(
        &self,
        cwd: &str,
        _model: &str,
    ) -> Result<Vec<ModelOption>, ProviderError> {
        let (started, finish) = self.discovery.lock().unwrap().take().unwrap();
        started.send(()).unwrap();
        finish
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        self.list_models(cwd).await
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let thread_id = request.thread.id;
        let run_id = request.run.id;
        let message_id = MessageId::new();
        let send = |event| async {
            events
                .send(event)
                .await
                .map_err(|_| ProviderError::EventConsumerStopped)
        };
        send(ProviderEvent::TurnStarted {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        })
        .await?;
        send(ProviderEvent::AssistantDelta {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            message_id: message_id.clone(),
            text: "First chunk".to_owned(),
            stream_timing: Some(AssistantStreamTiming {
                first_chunk_bytes: "First chunk".len(),
                streamed_bytes: "First chunk".len(),
                elapsed_ms: 0,
            }),
        })
        .await?;
        let gate = self.finish_reply.lock().unwrap().take().unwrap();
        gate.await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        send(ProviderEvent::AssistantDelta {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            message_id,
            text: ", final chunk".to_owned(),
            stream_timing: Some(AssistantStreamTiming {
                first_chunk_bytes: "First chunk".len(),
                streamed_bytes: "First chunk, final chunk".len(),
                elapsed_ms: 500,
            }),
        })
        .await?;
        send(ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status: meridian_core::orchestration::TerminalRunStatus::Completed,
            error: None,
        })
        .await
    }

    async fn answer_isolated_prompt(
        &self,
        request: meridian_provider::IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        ReplayProvider::default()
            .answer_isolated_prompt(request)
            .await
    }
}

pub(super) enum ReplyStep {
    Text(&'static str),
    Tool(&'static str, serde_json::Value),
    Steered(String),
    Usage(u64, Option<u64>),
    Finish,
    Interrupt,
    Fail,
}

pub(super) struct ControlledReply {
    pub(super) thread_id: ThreadId,
    pub(super) run_id: RunId,
    pub(super) prompt: String,
    pub(super) attachments: Vec<meridian_provider::ProviderAttachment>,
    pub(super) steps: mpsc::UnboundedSender<ReplyStep>,
}

pub(super) struct NavigationProvider {
    pub(super) replies: mpsc::UnboundedSender<ControlledReply>,
    pub(super) active: Mutex<std::collections::HashMap<ThreadId, ControlledReply>>,
}

#[async_trait::async_trait]
impl ProviderDriver for NavigationProvider {
    fn instance_id(&self) -> &str {
        "navigation-test"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: self.instance_id().to_owned(),
            display_name: "Test provider".into(),
            driver: "test".into(),
            capabilities: ProviderCapabilities {
                steer: true,
                ..Default::default()
            },
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let thread_id = request.thread.id;
        let run_id = request.run.id;
        let message_id = MessageId::new();
        let (steps, mut receiver) = mpsc::unbounded_channel();
        let reply = || ControlledReply {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            prompt: request.prompt.text.clone(),
            attachments: request.attachments.clone(),
            steps: steps.clone(),
        };
        self.active
            .lock()
            .unwrap()
            .insert(thread_id.clone(), reply());
        let send = |event| async {
            events
                .send(event)
                .await
                .map_err(|_| ProviderError::EventConsumerStopped)
        };
        send(ProviderEvent::TurnStarted {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        })
        .await?;
        self.replies
            .send(reply())
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        let status = loop {
            let text = match receiver.recv().await {
                Some(ReplyStep::Text(text)) => text.to_owned(),
                Some(ReplyStep::Tool(title, payload)) => {
                    send(ProviderEvent::TurnItemUpdate {
                        thread_id: thread_id.clone(),
                        run_id: run_id.clone(),
                        item_id: meridian_core::ids::TurnItemId::new(),
                        parent_item_id: None,
                        kind: TurnItemKind::ToolCall,
                        status: meridian_core::domain::TurnItemStatus::Completed,
                        title: Some(title.into()),
                        text: None,
                        payload: Some(payload),
                        append_text: false,
                    })
                    .await?;
                    continue;
                }
                Some(ReplyStep::Steered(text)) => format!(" | steered with {text}"),
                Some(ReplyStep::Usage(used, window)) => {
                    send(ProviderEvent::ContextUsage {
                        thread_id: thread_id.clone(),
                        run_id: run_id.clone(),
                        usage: meridian_core::domain::ContextUsage::new(used, window),
                    })
                    .await?;
                    continue;
                }
                Some(ReplyStep::Finish) => break TerminalRunStatus::Completed,
                Some(ReplyStep::Interrupt) => break TerminalRunStatus::Interrupted,
                Some(ReplyStep::Fail) => break TerminalRunStatus::Failed,
                None => return Err(ProviderError::EventConsumerStopped),
            };
            send(ProviderEvent::AssistantDelta {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                message_id: message_id.clone(),
                text,
                stream_timing: None,
            })
            .await?;
        };
        self.active.lock().unwrap().remove(&thread_id);
        send(ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status,
            error: None,
        })
        .await
    }

    async fn steer_turn(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        message: &Message,
        attachments: &[meridian_provider::ProviderAttachment],
    ) -> Result<SteerDelivery, ProviderError> {
        match message.text.as_str() {
            "Provider rejects this steer" => return Ok(SteerDelivery::Unavailable),
            "Provider loses this acknowledgment" => {
                return Err(ProviderError::Runtime(
                    "Steering delivery could not be confirmed".into(),
                ));
            }
            _ => {}
        }
        let text = if attachments.is_empty() {
            message.text.clone()
        } else {
            let bytes = std::fs::read(&attachments[0].path).unwrap();
            String::from_utf8(bytes).unwrap()
        };
        let active = self.active.lock().unwrap();
        let Some(reply) = active
            .get(thread_id)
            .filter(|reply| reply.run_id == *run_id)
        else {
            return Ok(SteerDelivery::Unavailable);
        };
        reply
            .steps
            .send(ReplyStep::Steered(text))
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        Ok(SteerDelivery::Accepted)
    }

    async fn interrupt_turn(
        &self,
        thread_id: ThreadId,
        run_id: meridian_core::ids::RunId,
    ) -> Result<(), ProviderError> {
        let active = self.active.lock().unwrap();
        let reply = active
            .get(&thread_id)
            .filter(|reply| reply.run_id == run_id)
            .ok_or_else(|| ProviderError::Runtime("wrong run was interrupted".to_owned()))?;
        reply
            .steps
            .send(ReplyStep::Interrupt)
            .map_err(|_| ProviderError::EventConsumerStopped)
    }
}

pub(super) struct QuestionProvider(pub(super) mpsc::UnboundedSender<Answers>);

#[async_trait::async_trait]
impl ProviderDriver for QuestionProvider {
    fn instance_id(&self) -> &str {
        "question-test"
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let thread_id = request.thread.id;
        let run_id = request.run.id;
        let send = |event| async {
            events
                .send(event)
                .await
                .map_err(|_| ProviderError::EventConsumerStopped)
        };
        send(ProviderEvent::TurnStarted {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        })
        .await?;
        let request_id = RuntimeRequestId::new();
        let response = request.permission_handler.register_user_input(&request_id);
        let open_question = |id: &str, prompt: &str, secret| Question {
            id: id.into(),
            header: None,
            prompt: prompt.into(),
            options: vec![],
            multiple: false,
            required: true,
            secret,
            text: TextAnswer::Instead,
        };
        let form = QuestionForm {
            intro: None,
            questions: vec![
                Question {
                    id: "store".into(),
                    header: Some("Storage".into()),
                    prompt: "Which database?".into(),
                    options: (1..=12)
                        .map(|index| QuestionOption {
                            label: format!("Storage option {index}"),
                            description: Some("An alternative for the workspace".into()),
                        })
                        .chain([QuestionOption {
                            label: "Postgres".into(),
                            description: Some("Shared and relational".into()),
                        }])
                        .collect(),
                    multiple: false,
                    required: true,
                    secret: false,
                    text: TextAnswer::Alongside,
                },
                open_question("details", "What constraints apply?", false),
                open_question("custom", "How should we deploy?", true),
            ],
        };
        send(ProviderEvent::PermissionRequested {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            request_id: request_id.clone(),
            parent_item_id: None,
            kind: meridian_core::domain::ProviderRequestKind::UserInput,
            prompt: "Agent needs your input".into(),
            payload: Some(serde_json::to_value(form).unwrap()),
        })
        .await?;
        let answer = response
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        let status = if let Some(answers) = answer {
            self.0.send(answers).unwrap();
            InputStatus::Sent
        } else {
            InputStatus::Skipped
        };
        send(ProviderEvent::UserInputClosed {
            thread_id: thread_id.clone(),
            request_id,
            status,
        })
        .await?;
        send(ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        })
        .await
    }
}
