use async_trait::async_trait;
use meridian_core::domain::Message;
use meridian_core::ids::{RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{
    IsolatedPrompt, ModelOption, ProviderAttachment, ProviderCapabilities, ProviderDescriptor,
    ProviderDriver, ProviderError, ProviderEvent, ProviderTurnRequest, SteerDelivery,
    SubAgentMessage,
};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};

pub(crate) struct Prompted {
    pub(crate) request: ProviderTurnRequest,
    events: mpsc::Sender<ProviderEvent>,
    end: oneshot::Sender<Result<(), ProviderError>>,
}

impl Prompted {
    pub(crate) async fn send(&self, event: ProviderEvent) {
        self.events.send(event).await.unwrap();
    }

    pub(crate) async fn start(&self) {
        self.send(ProviderEvent::TurnStarted {
            thread_id: self.request.thread.id.clone(),
            run_id: self.request.run.id.clone(),
        })
        .await;
    }

    pub(crate) async fn finish(self, status: TerminalRunStatus) {
        let finished = ProviderEvent::TurnFinished {
            thread_id: self.request.thread.id.clone(),
            run_id: self.request.run.id.clone(),
            status,
            error: None,
        };
        self.send(finished).await;
        self.end.send(Ok(())).unwrap();
    }
}

pub(crate) struct Played {
    name: String,
    prompts: mpsc::UnboundedSender<Prompted>,
    heard: Mutex<Vec<String>>,
}

impl Played {
    pub(crate) fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<Prompted>) {
        let (sender, prompts) = mpsc::unbounded_channel();
        let played = Self {
            name: "played".to_owned(),
            prompts: sender,
            heard: Mutex::default(),
        };
        (Arc::new(played), prompts)
    }

    pub(crate) fn another(&self, name: &str) -> Arc<Self> {
        Arc::new(Self {
            name: name.to_owned(),
            prompts: self.prompts.clone(),
            heard: Mutex::default(),
        })
    }

    fn hear(&self, what: String) {
        self.heard.lock().unwrap().push(what);
    }

    pub(crate) fn heard(&self) -> Vec<String> {
        std::mem::take(&mut self.heard.lock().unwrap())
    }
}

#[async_trait]
impl ProviderDriver for Played {
    fn instance_id(&self) -> &str {
        &self.name
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: self.name.clone(),
            display_name: format!("Played {}", self.name),
            driver: "played".to_owned(),
            capabilities: ProviderCapabilities {
                steer: true,
                ..ProviderCapabilities::default()
            },
        }
    }

    async fn list_models(&self, cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        Ok(vec![ModelOption {
            id: format!("model in {cwd}"),
            ..ModelOption::default()
        }])
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let (end, ended) = oneshot::channel();
        let prompted = Prompted {
            request,
            events,
            end,
        };
        self.prompts.send(prompted).ok().unwrap();
        ended.await.unwrap()
    }

    async fn steer_turn(
        &self,
        _thread_id: &ThreadId,
        _run_id: &RunId,
        message: &Message,
        _attachments: &[ProviderAttachment],
    ) -> Result<SteerDelivery, ProviderError> {
        self.hear(format!("steer: {}", message.text));
        Ok(SteerDelivery::Unavailable)
    }

    async fn interrupt_turn(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<(), ProviderError> {
        self.hear(format!("interrupt {thread_id} {run_id}"));
        Ok(())
    }

    async fn stop_sub_agent(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        self.hear(format!("stop {launch} in {thread_id} {run_id}"));
        Ok(SteerDelivery::Accepted)
    }

    async fn message_sub_agent(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
        message: SubAgentMessage<'_>,
    ) -> Result<SteerDelivery, ProviderError> {
        self.hear(format!(
            "tell {launch} in {thread_id} {run_id}: {}",
            message.text
        ));
        Ok(SteerDelivery::Accepted)
    }

    async fn answer_isolated_prompt(
        &self,
        request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        Ok(Some(format!("answer to {}", request.prompt)))
    }

    async fn close_thread(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.hear(format!("close {thread_id}"));
        Ok(())
    }
}
