use super::app_server::{AppServer, HANDSHAKE_TIMEOUT};
use super::subagents::Workers;
use super::turn::Policy;
use super::{CodexProvider, servers};
use crate::ProviderError;
use crate::continuity::{Holds, SessionMemory};
use crate::driver::SteerDelivery;
use crate::request::{ProviderTurnRequest, turn_cwd};
use meridian_acp::AcpClient;
use meridian_core::handoff::{SessionCut, SessionFork};
use meridian_core::ids::RunId;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::time::{Instant, timeout_at};

const RESUME_TIMEOUT: Duration = Duration::from_secs(60);

pub(super) struct CodexThread {
    pub(super) codex_id: String,
    pub(super) memory: SessionMemory,
    pub(super) default_model: Option<String>,
    pub(super) used_plan: std::sync::atomic::AtomicBool,
    pub(super) server: Arc<AppServer>,
    pub(super) turn_lock: Mutex<()>,
    pub(super) active: std::sync::Mutex<Option<ActiveTurn>>,
}

impl CodexThread {
    pub(super) async fn tell(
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

pub(super) struct ActiveTurn {
    pub(super) run_id: RunId,
    pub(super) turn_id: watch::Sender<Option<String>>,
    pub(super) cancel: watch::Sender<bool>,
    pub(super) answered: bool,
    pub(super) resume: mpsc::UnboundedSender<Resume>,
    pub(super) sub_agents: Workers,
}

pub(super) struct Resume {
    pub(super) message_id: String,
    pub(super) input: Vec<Value>,
    pub(super) reply: oneshot::Sender<Result<SteerDelivery, ProviderError>>,
}

impl ActiveTurn {
    pub(super) fn cancel(&self) -> (Option<String>, Vec<(String, String)>) {
        self.cancel.send_replace(true);
        let own = self.turn_id.borrow().clone().filter(|_| !self.answered);
        (own, self.sub_agents.running())
    }
}

pub(super) struct TurnGuard(pub(super) Arc<CodexThread>);

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.0.server.router.close(&self.0.codex_id);
        if let Ok(mut active) = self.0.active.lock() {
            *active = None;
        }
    }
}

async fn release(client: &AcpClient, thread_id: &str) {
    let unsubscribe = client.request("thread/unsubscribe", json!({"threadId": thread_id}));
    let _ = tokio::time::timeout(HANDSHAKE_TIMEOUT, unsubscribe).await;
}

async fn fork_at(
    client: &AcpClient,
    settings: &Value,
    source: &SessionFork,
) -> Option<(String, Value, Holds)> {
    let SessionCut::Through(last_turn_id) = &source.cut else {
        return None;
    };
    let mut params = settings.clone();
    params["threadId"] = json!(source.session_id);
    params["lastTurnId"] = json!(last_turn_id);
    let deadline = Instant::now() + RESUME_TIMEOUT;
    let asked = client.start_request("thread/fork", params);
    let pending = timeout_at(deadline, asked).await.ok()?.ok()?;
    let mut reply = Box::pin(pending.response());
    let Ok(answered) = timeout_at(deadline, &mut reply).await else {
        tracing::warn!("codex thread/fork timed out; starting a new thread");
        let (client, source) = (client.clone(), source.session_id.clone());
        tokio::spawn(async move {
            let Ok(Ok(late)) = tokio::time::timeout(RESUME_TIMEOUT, reply).await else {
                return;
            };
            let id = late["thread"]["id"].as_str();
            if let Some(id) = id.filter(|id| !id.is_empty() && *id != source) {
                release(&client, id).await;
            }
        });
        return None;
    };
    let result = answered.ok()?;
    let thread = &result["thread"];
    let id = thread["id"].as_str()?;
    if id.is_empty() || id == source.session_id {
        return None;
    }
    let last = thread["turns"].as_array().and_then(|turns| turns.last());
    if !last.is_some_and(|turn| turn["id"] == *last_turn_id && turn["status"] == "completed") {
        release(client, id).await;
        return None;
    }
    Some((id.to_owned(), result, Holds::Reopened))
}

impl CodexProvider {
    pub(super) async fn thread_for(
        &self,
        request: &ProviderTurnRequest,
    ) -> Result<Arc<CodexThread>, ProviderError> {
        let mut current = self.threads.open(&request.thread.id).await;
        let fork = request.conversation.fork.as_ref();
        let previous = current.clone();
        if let Some(thread) = &previous
            && fork.is_none()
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
        let resume = match &previous {
            Some(thread) => Some((thread.codex_id.clone(), thread.memory.reopened())),
            None => request
                .conversation
                .session_id
                .clone()
                .map(|id| (id, Holds::Reopened)),
        };
        let resumed = match (fork, resume) {
            (Some(source), _) => fork_at(&server.client, &settings, source).await,
            (None, Some((codex_id, holds))) => {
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
            (None, None) => None,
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[tokio::test(start_paused = true)]
    async fn a_fork_answered_after_the_deadline_is_let_go() {
        let (ours, agent) = tokio::io::duplex(4096);
        let (reader, writer) = tokio::io::split(ours);
        let (client, _events) = AcpClient::new(reader, writer);
        let (asked, mut answer) = tokio::io::split(agent);
        let mut asked = BufReader::new(asked).lines();
        let mut next = async || -> Value {
            let line = asked.next_line().await.unwrap().unwrap();
            serde_json::from_str(&line).unwrap()
        };
        let source = SessionFork {
            session_id: "original".into(),
            cut: SessionCut::Through("turn".into()),
        };
        assert!(fork_at(&client, &json!({}), &source).await.is_none());
        let fork = next().await;
        assert_eq!(fork["method"], "thread/fork");
        let late = json!({"id": fork["id"], "result": {"thread": {"id": "late"}}});
        answer
            .write_all(format!("{late}\n").as_bytes())
            .await
            .unwrap();
        let release = next().await;
        assert_eq!(release["method"], "thread/unsubscribe");
        assert_eq!(release["params"]["threadId"], "late");
    }

    #[tokio::test(start_paused = true)]
    async fn a_fork_that_cannot_even_be_sent_gives_up_too() {
        let (ours, _stalled) = tokio::io::duplex(64);
        let (reader, writer) = tokio::io::split(ours);
        let (client, _events) = AcpClient::new(reader, writer);
        let brief = Duration::from_secs(1);
        while tokio::time::timeout(brief, client.notify("fill", json!({})))
            .await
            .is_ok()
        {}
        let source = SessionFork {
            session_id: "original".into(),
            cut: SessionCut::Through("turn".into()),
        };
        let settings = json!({});
        let fork = fork_at(&client, &settings, &source);
        let given_up = tokio::time::timeout(RESUME_TIMEOUT * 2, fork).await;
        assert!(given_up.expect("the fork never gave up").is_none());
    }
}
