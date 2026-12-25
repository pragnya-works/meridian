use super::drive::{self, Agent, Sink};
use super::turn::{Post, Target, Turn};
use super::{Delegation, Holder};
use async_trait::async_trait;
use meridian_core::domain::Message;
use meridian_core::ids::{RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{
    IsolatedPrompt, ModelOption, ProviderAttachment, ProviderDescriptor, ProviderDriver,
    ProviderError, ProviderEvent, ProviderTurnRequest, SteerDelivery, SubAgentMessage,
};
use std::sync::{Arc, OnceLock};
use tokio::sync::{mpsc, oneshot, watch};

pub(super) struct DelegatingDriver {
    inner: Arc<dyn ProviderDriver>,
    delegation: Delegation,
    turn: OnceLock<Arc<Turn>>,
    stop: watch::Sender<bool>,
}

impl DelegatingDriver {
    pub fn new(inner: Arc<dyn ProviderDriver>, delegation: Delegation) -> Self {
        Self {
            inner,
            delegation,
            turn: OnceLock::new(),
            stop: watch::Sender::default(),
        }
    }

    fn running(&self, run_id: &RunId) -> Option<&Arc<Turn>> {
        self.turn.get().filter(|turn| turn.run_id == *run_id)
    }
}

struct EndTurn(Arc<Turn>);

impl Drop for EndTurn {
    fn drop(&mut self) {
        self.0.stop_all();
        self.0.close_events();
    }
}

#[async_trait]
impl ProviderDriver for DelegatingDriver {
    fn instance_id(&self) -> &str {
        self.inner.instance_id()
    }

    fn descriptor(&self) -> ProviderDescriptor {
        self.inner.descriptor()
    }

    async fn start_turn(
        &self,
        mut request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let holder = Holder::of(&request.thread.id, self.inner.as_ref());
        request
            .tool_servers
            .push(self.delegation.tool_server(&holder));
        let turn = Arc::new(Turn::new(
            request.clone(),
            self.inner.clone(),
            events,
            self.stop.clone(),
        ));
        let turn = self.turn.get_or_init(|| turn).clone();
        let _end = EndTurn(turn.clone());
        let agent = Agent {
            node: None,
            driver: self.inner.clone(),
            request,
        };
        let stop = self.stop.subscribe();
        let ended = drive::drive(&self.delegation, &turn, agent, stop, &mut Sink::own()).await;
        let completed =
            |outcome: &super::events::Outcome| outcome.status == TerminalRunStatus::Completed;
        if !ended.as_ref().is_ok_and(completed) {
            turn.stop_all();
        }
        turn.settled(None).await;
        let outcome = ended?;
        turn.emit(ProviderEvent::TurnFinished {
            thread_id: turn.thread_id.clone(),
            run_id: turn.run_id.clone(),
            status: outcome.status,
            error: outcome.error,
        })
        .await;
        Ok(())
    }

    async fn steer_turn(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        message: &Message,
        attachments: &[ProviderAttachment],
    ) -> Result<SteerDelivery, ProviderError> {
        let steered = self
            .inner
            .steer_turn(thread_id, run_id, message, attachments)
            .await?;
        let Some(turn) = self.running(run_id) else {
            return Ok(steered);
        };
        if steered == SteerDelivery::Accepted {
            return Ok(steered);
        }
        let (taken, delivered) = oneshot::channel();
        let post = Post {
            text: message.text.clone(),
            attachments: attachments.to_vec(),
            taken,
        };
        if turn.post(None, post).is_err() {
            return Ok(steered);
        }
        Ok(delivered.await.unwrap_or(SteerDelivery::Unavailable))
    }

    async fn interrupt_turn(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<(), ProviderError> {
        self.stop.send_replace(true);
        if let Some(turn) = self.running(&run_id) {
            turn.stop_all();
        }
        self.inner.interrupt_turn(thread_id, run_id).await
    }

    async fn stop_sub_agent(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        if let Some(turn) = self.running(run_id) {
            match turn.target(launch) {
                Target::Task => {
                    return Ok(if turn.stop_task(launch) {
                        SteerDelivery::Accepted
                    } else {
                        SteerDelivery::Unavailable
                    });
                }
                Target::Within {
                    driver,
                    thread_id,
                    run_id,
                } => return driver.stop_sub_agent(&thread_id, &run_id, launch).await,
                Target::Elsewhere => {}
            }
        }
        self.inner.stop_sub_agent(thread_id, run_id, launch).await
    }

    async fn message_sub_agent(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
        message: SubAgentMessage<'_>,
    ) -> Result<SteerDelivery, ProviderError> {
        if let Some(turn) = self.running(run_id) {
            match turn.target(launch) {
                Target::Task => return drive::tell(turn, launch, message.text).await,
                Target::Within {
                    driver,
                    thread_id,
                    run_id,
                } => {
                    return driver
                        .message_sub_agent(&thread_id, &run_id, launch, message)
                        .await;
                }
                Target::Elsewhere => {}
            }
        }
        self.inner
            .message_sub_agent(thread_id, run_id, launch, message)
            .await
    }

    async fn list_models(&self, cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        self.inner.list_models(cwd).await
    }

    async fn answer_isolated_prompt(
        &self,
        prompt: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        self.inner.answer_isolated_prompt(prompt).await
    }

    async fn close_thread(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.inner.close_thread(thread_id).await
    }
}
