use super::children::{Child, Protocol};
use super::prompting::native_steer;
use super::turn::TurnState;
use super::{AcpProvider, AcpSession, grok};
use crate::ProviderError;
use crate::driver::SteerDelivery;
use meridian_acp::AcpError;
use meridian_core::ids::{RunId, ThreadId, TurnItemId};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

const SESSION_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) type Delivery = oneshot::Sender<Result<SteerDelivery, ProviderError>>;

pub(super) enum ChildRequest {
    Stop {
        launch: TurnItemId,
        reply: Delivery,
    },
    Message {
        launch: TurnItemId,
        prompt: Value,
        reply: Delivery,
    },
}

const ENDING_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Ending {
    pub(super) cancelled: bool,
    pub(super) stopped_waiting: bool,
    give_up: Option<Instant>,
}

impl Ending {
    fn gave_up(&self) -> bool {
        self.give_up.is_some_and(|at| Instant::now() >= at)
    }

    pub(super) async fn given_up(&self) {
        match self.give_up {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending().await,
        }
    }
}

impl TurnState {
    pub(super) async fn end_children(&mut self, ending: &mut Ending, waiting: bool) {
        ending.cancelled = true;
        ending.stopped_waiting = waiting;
        ending.give_up = Some(Instant::now() + ENDING_TIMEOUT);
        self.cancel_children().await;
    }

    pub(super) async fn ends(
        &mut self,
        ending: &mut Ending,
        result: &Result<Value, AcpError>,
    ) -> bool {
        let refused = matches!(result, Err(AcpError::JsonRpc(..)));
        if refused && !ending.cancelled && self.children.any_running() {
            self.end_children(ending, false).await;
        }
        match result {
            Err(_) if !refused => true,
            _ if ending.cancelled || refused => !self.children.drains() || ending.gave_up(),
            _ => !self.children.busy(),
        }
    }
}

impl TurnState {
    pub(super) async fn on_child_request(&mut self, request: ChildRequest) {
        match request {
            ChildRequest::Stop { launch, reply } => {
                let _ = reply.send(self.stop_child(&launch).await);
            }
            ChildRequest::Message {
                launch,
                prompt,
                reply,
            } => self.message_child(&launch, prompt, reply),
        }
    }

    fn session_shown_by(&self, launch: &TurnItemId) -> Option<(&str, &Child)> {
        self.children
            .sessions
            .iter()
            .find(|(_, child)| {
                let tool = child.launch.as_ref().and_then(|call| self.tools.get(call));
                tool.is_some_and(|tool| tool.item_id == *launch)
            })
            .map(|(session, child)| (session.as_str(), child))
    }

    pub(super) async fn stop_child(
        &mut self,
        launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        let Some((target, _)) = self.session_shown_by(launch) else {
            return Ok(SteerDelivery::Unavailable);
        };
        let target = target.to_owned();
        let below = self.sessions_below(Some(&target));
        let at_work = self.running(&below);
        if at_work.is_empty() {
            return Ok(SteerDelivery::Unavailable);
        }
        self.mark_stopping(&below);
        self.end_sessions(at_work).await?;
        Ok(SteerDelivery::Accepted)
    }

    pub(super) async fn cancel_children(&mut self) {
        let all = self.sessions_below(None);
        let at_work = self.running(&all);
        self.mark_stopping(&all);
        if let Err(error) = self.end_sessions(at_work).await {
            tracing::warn!(%error, "could not end every sub-agent");
        }
    }

    fn sessions_below(&self, ancestor: Option<&str>) -> Vec<String> {
        let mut sessions = self
            .children
            .sessions
            .keys()
            .filter(|session| {
                ancestor.is_none_or(|ancestor| self.children.is_below(session, ancestor))
            })
            .cloned()
            .collect::<Vec<_>>();
        sessions.sort_by_cached_key(|session| {
            let depth = self.children.ancestry(session).count();
            (std::cmp::Reverse(depth), session.clone())
        });
        sessions
    }

    fn running(&self, sessions: &[String]) -> Vec<String> {
        sessions
            .iter()
            .filter(|session| {
                let child = self.children.sessions.get(*session);
                child.is_some_and(|child| child.running && child.announced.cancellable)
            })
            .cloned()
            .collect()
    }

    fn mark_stopping(&mut self, sessions: &[String]) {
        for session in sessions {
            if let Some(child) = self.children.sessions.get_mut(session) {
                child.stopping = true;
            }
        }
    }

    pub(super) fn forget_stops(&mut self) {
        for child in self.children.sessions.values_mut() {
            child.stopping = false;
        }
    }

    pub(super) async fn end_sessions(&self, sessions: Vec<String>) -> Result<(), ProviderError> {
        let mut ended = Ok(());
        for session in sessions {
            let protocol = self
                .children
                .sessions
                .get(&session)
                .map(|child| child.announced.protocol);
            let one = match protocol {
                Some(Protocol::OpenCode { .. }) => self.close_session(&session).await,
                Some(Protocol::Grok) => self.cancel_grok_child(&session).await,
                _ => self
                    .session
                    .client
                    .cancel(&session)
                    .await
                    .map_err(|error| self.session.failure("session/cancel failed", error)),
            };
            ended = ended.and(one);
        }
        ended
    }

    async fn cancel_grok_child(&self, session: &str) -> Result<(), ProviderError> {
        let spawned = self
            .session
            .grok
            .as_ref()
            .and_then(|grok| grok.spawned(session));
        let Some(spawned) = spawned else {
            return Ok(());
        };
        grok::cancel_subagent(&self.session.client, &spawned.id)
            .await
            .map_err(|error| self.session.failure("could not stop a sub-agent", error))
    }

    pub(super) async fn close_session(&self, session: &str) -> Result<(), ProviderError> {
        let params = json!({ "sessionId": session });
        session_request(&self.session, "session/close", params).await
    }

    pub(super) async fn resume_session(&self, session: &str) -> Result<(), ProviderError> {
        session_request(
            &self.session,
            "session/resume",
            resume(&self.session, session),
        )
        .await
    }

    fn message_grok_child(&self, session: &str, prompt: Value, reply: Delivery) {
        let spawned = self
            .session
            .grok
            .as_ref()
            .and_then(|grok| grok.spawned(session));
        let Some(spawned) = spawned else {
            let _ = reply.send(Ok(SteerDelivery::Unavailable));
            return;
        };
        let parent = self.session.clone();
        tokio::spawn(async move {
            let delivery = grok::message_subagent(
                &parent.client,
                &parent.session_id,
                &spawned.address,
                prompt,
            )
            .await;
            let _ = reply.send(delivery);
        });
    }

    fn message_child(&self, launch: &TurnItemId, prompt: Value, reply: Delivery) {
        let grok_child = self
            .session_shown_by(launch)
            .filter(|(_, child)| {
                child.running && !child.stopping && child.announced.protocol == Protocol::Grok
            })
            .map(|(session, _)| session.to_owned());
        if let Some(session) = grok_child {
            return self.message_grok_child(&session, prompt, reply);
        }
        let session = self
            .session_shown_by(launch)
            .filter(|(_, child)| {
                child.running
                    && !child.stopping
                    && child.announced.protocol == Protocol::OpenCode { steers: true }
            })
            .map(|(session, _)| session.to_owned());
        let Some(session) = session else {
            let _ = reply.send(Ok(SteerDelivery::Unavailable));
            return;
        };
        let parent = self.session.clone();
        tokio::spawn(async move {
            let params = resume(&parent, &session);
            let delivery = match session_request(&parent, "session/resume", params).await {
                Ok(()) => native_steer(&parent.client, &session, prompt)
                    .await
                    .map_err(|error| match error {
                        ProviderError::Runtime(reason) => ProviderError::Unconfirmed(reason),
                        other => other,
                    }),
                Err(error) => Err(error),
            };
            let _ = reply.send(delivery);
        });
    }
}

fn resume(parent: &AcpSession, session: &str) -> Value {
    json!({
        "sessionId": session,
        "cwd": parent.cwd,
        "mcpServers": parent.mcp_servers,
    })
}

async fn session_request(
    parent: &AcpSession,
    method: &str,
    params: Value,
) -> Result<(), ProviderError> {
    let context = format!("{method} failed");
    tokio::time::timeout(SESSION_TIMEOUT, parent.client.request(method, params))
        .await
        .map_err(|_| parent.failure(&context, "timed out"))?
        .map(|_| ())
        .map_err(|error| parent.failure(&context, error))
}

impl AcpProvider {
    pub(super) async fn ask_of_child<F>(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        request: impl FnOnce(Arc<AcpSession>, Delivery) -> F,
    ) -> Result<SteerDelivery, ProviderError>
    where
        F: Future<Output = Result<ChildRequest, ProviderError>>,
    {
        let Some(session) = self.sessions.get(thread_id).await else {
            return Ok(SteerDelivery::Unavailable);
        };
        let Some(requests) = session
            .active
            .lock()
            .expect("ACP turn mutex poisoned")
            .as_ref()
            .filter(|active| active.run_id == *run_id && !*active.cancel.borrow())
            .map(|active| active.children.clone())
        else {
            return Ok(SteerDelivery::Unavailable);
        };
        let (reply, answered) = oneshot::channel();
        if requests.send(request(session, reply).await?).is_err() {
            return Ok(SteerDelivery::Unavailable);
        }
        answered.await.unwrap_or(Ok(SteerDelivery::Unavailable))
    }
}
