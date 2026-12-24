//! What a user asks of one sub-agent in a session of its own, or of all of
//! them when the turn is stopped.

use super::children::{Child, Protocol};
use super::{AcpProvider, AcpSession, TurnState, native_steer};
use crate::{ProviderError, SteerDelivery};
use meridian_acp::AcpError;
use meridian_core::ids::{RunId, ThreadId, TurnItemId};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// How long an agent may take to close or resume a session.
const SESSION_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) type Delivery = oneshot::Sender<Result<SteerDelivery, ProviderError>>;

/// What the user asks of the sub-agent that the item `launch` shows.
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

/// How long sub-agents that were told to end may take to say they did.
const ENDING_TIMEOUT: Duration = Duration::from_secs(10);

/// What a turn that has sub-agents has been told about ending.
#[derive(Default)]
pub(super) struct Ending {
    /// Its sub-agents were told to end.
    pub(super) cancelled: bool,
    /// The user stopped it while it only waited for them.
    pub(super) stopped_waiting: bool,
    /// When it stops waiting for them to say they did.
    give_up: Option<Instant>,
}

impl Ending {
    fn gave_up(&self) -> bool {
        self.give_up.is_some_and(|at| Instant::now() >= at)
    }

    /// Ready once it is time to stop waiting for stopped sub-agents.
    pub(super) async fn given_up(&self) {
        match self.give_up {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending().await,
        }
    }
}

impl TurnState {
    /// Tells every sub-agent to end. `waiting` says that the prompt had
    /// returned, so that they were all the turn still did.
    pub(super) async fn end_children(&mut self, ending: &mut Ending, waiting: bool) {
        ending.cancelled = true;
        ending.stopped_waiting = waiting;
        ending.give_up = Some(Instant::now() + ENDING_TIMEOUT);
        self.cancel_children().await;
    }

    /// Whether the turn is over, now that its prompt ended with `result`.
    pub(super) async fn ends(
        &mut self,
        ending: &mut Ending,
        result: &Result<Value, AcpError>,
    ) -> bool {
        // A prompt the agent refused leaves its session up, and with it
        // sub-agents that no one would see once the turn is over.
        let refused = matches!(result, Err(AcpError::JsonRpc(..)));
        if refused && !ending.cancelled && self.children.any_running() {
            self.end_children(ending, false).await;
        }
        match result {
            Err(_) if !refused => true,
            // Stopped sub-agents still say how they ended.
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

    /// Ends the sub-agent that the item `launch` shows, and those below it.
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

    /// Ends every sub-agent, when the user stops the turn.
    pub(super) async fn cancel_children(&mut self) {
        let all = self.sessions_below(None);
        let at_work = self.running(&all);
        self.mark_stopping(&all);
        if let Err(error) = self.end_sessions(at_work).await {
            tracing::warn!(%error, "could not end every sub-agent");
        }
    }

    /// `ancestor` and the sessions below it, or all of them, the deepest
    /// first: one that hears its own sub-agent ended would otherwise go on.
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

    /// The user spoke to the agent again, which may start a sub-agent over.
    pub(super) fn forget_stops(&mut self) {
        for child in self.children.sessions.values_mut() {
            child.stopping = false;
        }
    }

    /// Ends each of `sessions`, and reports the first that could not be.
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

    /// Gives the working sub-agent that `launch` shows a message. OpenCode
    /// takes it once the sub-agent's session is resumed here.
    fn message_child(&self, launch: &TurnItemId, prompt: Value, reply: Delivery) {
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
                    // The message was sent, so it may have arrived.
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
        "mcpServers": parent.profile.config.mcp_servers,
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
    /// Hands the running turn what the user asks of one of its sub-agents, and
    /// waits for its answer.
    pub(super) async fn ask_of_child<F>(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        request: impl FnOnce(Arc<AcpSession>, Delivery) -> F,
    ) -> Result<SteerDelivery, ProviderError>
    where
        F: Future<Output = Result<ChildRequest, ProviderError>>,
    {
        let Some(session) = self.sessions.lock().await.get(thread_id).cloned() else {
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
        // A turn that ends first drops it unanswered.
        answered.await.unwrap_or(Ok(SteerDelivery::Unavailable))
    }
}
