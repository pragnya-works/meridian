mod forms;
mod grok;

use crate::ProviderError;
use crate::event::ProviderEvent;
use crate::permission::PermissionHandler;
use crate::request::ProviderTurnRequest;
pub(crate) use forms::{Reply, acp_form, codex_form};
pub(crate) use grok::{grok_plan_form, grok_question_form};
use meridian_acp::AcpClient;
use meridian_core::domain::ProviderRequestKind;
use meridian_core::ids::{RunId, RuntimeRequestId, ThreadId, TurnItemId};
use meridian_core::user_input::{Answers, InputStatus, QuestionForm};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinSet};

struct Pending {
    request_id: RuntimeRequestId,
    parent_item_id: Option<TurnItemId>,
    task: AbortHandle,
    form: QuestionForm,
    reply: Reply,
}

pub(crate) struct InputRequests {
    thread_id: ThreadId,
    run_id: RunId,
    handler: Arc<dyn PermissionHandler>,
    events: mpsc::Sender<ProviderEvent>,
    cancel: watch::Receiver<bool>,
    pending: HashMap<String, Pending>,
    tasks: JoinSet<ReadyAnswer>,
}

enum Completion {
    Answer(Option<Answers>),
    Expired,
    Cancelled,
}

pub(crate) struct ReadyAnswer(Value, RuntimeRequestId, Completion);

pub(crate) enum InputAdmission {
    Opened,
    Ignored,
    Unavailable,
}

impl InputRequests {
    pub fn new(
        request: &ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
        cancel: watch::Receiver<bool>,
    ) -> Self {
        Self {
            thread_id: request.thread.id.clone(),
            run_id: request.run.id.clone(),
            handler: request.permission_handler.clone(),
            events,
            cancel,
            pending: HashMap::new(),
            tasks: JoinSet::new(),
        }
    }

    pub async fn open(
        &mut self,
        client: &AcpClient,
        id: Value,
        parent_item_id: Option<TurnItemId>,
        form: Option<(QuestionForm, Reply)>,
        fallback: Reply,
        timeout_ms: Option<u64>,
    ) -> Result<InputAdmission, ProviderError> {
        let key = id.to_string();
        if self.pending.contains_key(&key) {
            return Ok(InputAdmission::Ignored);
        }
        if *self.cancel.borrow() {
            send(client, id, fallback.cancel()).await?;
            return Ok(InputAdmission::Ignored);
        }
        let Some((form, reply)) =
            form.filter(|(form, _)| form.is_valid() && self.pending.len() < 16)
        else {
            send(client, id, fallback.skip()).await?;
            return Ok(InputAdmission::Unavailable);
        };
        let request_id = RuntimeRequestId::new();
        let rx = self.handler.register_user_input(&request_id);
        let mut cancel = self.cancel.clone();
        let generation = request_id.clone();
        let task = self.tasks.spawn(async move {
            let deadline = async {
                match timeout_ms.and_then(|ms| {
                    tokio::time::Instant::now().checked_add(Duration::from_millis(ms))
                }) {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending::<()>().await,
                }
            };
            let result = tokio::select! {
                biased;
                _ = cancel.wait_for(|cancelled| *cancelled) => Completion::Cancelled,
                _ = deadline => Completion::Expired,
                result = rx => match result {
                    Ok(answers) => Completion::Answer(answers),
                    Err(_) => Completion::Cancelled,
                },
            };
            ReadyAnswer(id, generation, result)
        });
        self.pending.insert(
            key,
            Pending {
                request_id: request_id.clone(),
                parent_item_id: parent_item_id.clone(),
                task,
                form: form.clone(),
                reply,
            },
        );
        self.emit(ProviderEvent::PermissionRequested {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            request_id,
            parent_item_id,
            kind: ProviderRequestKind::UserInput,
            prompt: "Agent needs your input".into(),
            payload: Some(serde_json::to_value(form).expect("question form is serializable")),
        })
        .await?;
        Ok(InputAdmission::Opened)
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub async fn next(&mut self) -> ReadyAnswer {
        while let Some(result) = self.tasks.join_next().await {
            if let Ok(answer) = result {
                return answer;
            }
        }
        std::future::pending().await
    }

    pub async fn finish(
        &mut self,
        client: &AcpClient,
        ReadyAnswer(id, generation, result): ReadyAnswer,
    ) -> Result<(), ProviderError> {
        if self
            .pending
            .get(&id.to_string())
            .is_none_or(|pending| pending.request_id != generation)
        {
            return Ok(());
        }
        let Some(pending) = self.remove(&id) else {
            return Ok(());
        };
        let (reply, status) = if *self.cancel.borrow() {
            (pending.reply.cancel(), InputStatus::Closed)
        } else {
            match result {
                Completion::Answer(Some(answers)) if pending.form.accepts(&answers) => (
                    pending.reply.answer(&pending.form, &answers),
                    InputStatus::Sent,
                ),
                Completion::Answer(None) => (pending.reply.skip(), InputStatus::Skipped),
                Completion::Expired => (pending.reply.skip(), InputStatus::Closed),
                _ => (pending.reply.cancel(), InputStatus::Closed),
            }
        };
        let sent = send(client, id, reply).await;
        self.closed(
            pending.request_id,
            if sent.is_ok() {
                status
            } else {
                InputStatus::Unconfirmed
            },
        )
        .await?;
        sent
    }

    pub async fn cancel_all(&mut self, client: &AcpClient) -> Result<(), ProviderError> {
        let open: Vec<String> = self.pending.keys().cloned().collect();
        for key in open {
            let Some(pending) = self.take(&key) else {
                continue;
            };
            pending.task.abort();
            let sent = match serde_json::from_str(&key) {
                Ok(id) => send(client, id, pending.reply.cancel()).await,
                Err(_) => Ok(()),
            };
            self.closed(pending.request_id, InputStatus::Closed).await?;
            sent?;
        }
        Ok(())
    }

    pub async fn withdraw(&mut self, id: &Value) -> Result<(), ProviderError> {
        if let Some(pending) = self.remove(id) {
            pending.task.abort();
            self.closed(pending.request_id, InputStatus::Closed).await?;
        }
        Ok(())
    }

    pub async fn withdraw_below(&mut self, launch: &TurnItemId) -> Result<(), ProviderError> {
        let asked = self
            .pending
            .iter()
            .filter(|(_, pending)| pending.parent_item_id.as_ref() == Some(launch))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in asked {
            if let Some(pending) = self.take(&key) {
                pending.task.abort();
                self.closed(pending.request_id, InputStatus::Closed).await?;
            }
        }
        Ok(())
    }

    fn remove(&mut self, id: &Value) -> Option<Pending> {
        self.take(&id.to_string())
    }

    fn take(&mut self, key: &str) -> Option<Pending> {
        let pending = self.pending.remove(key)?;
        self.handler.abandon_user_input(&pending.request_id);
        Some(pending)
    }

    async fn closed(
        &self,
        request_id: RuntimeRequestId,
        status: InputStatus,
    ) -> Result<(), ProviderError> {
        self.emit(ProviderEvent::UserInputClosed {
            thread_id: self.thread_id.clone(),
            request_id,
            status,
        })
        .await
    }

    async fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.events
            .send(event)
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }
}

impl Drop for InputRequests {
    fn drop(&mut self) {
        for pending in self.pending.values() {
            self.handler.abandon_user_input(&pending.request_id);
        }
    }
}

async fn send(client: &AcpClient, id: Value, reply: Value) -> Result<(), ProviderError> {
    match tokio::time::timeout(Duration::from_secs(10), client.respond_flushed(id, reply)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(ProviderError::Runtime(
            "could not send the response to the agent".into(),
        )),
    }
}
