//! Stopping and messaging one sub-agent at the user's request.
//!
//! Codex lets a client stop any sub-agent. Whether it takes input for one from
//! a client depends on the model: where it does not, only the agent can write
//! to its sub-agents, so the agent is asked to pass the message on.

use super::super::{CodexProvider, CodexThread, HANDSHAKE_TIMEOUT, text_input};
use super::{Relay, Workers};
use crate::{ProviderError, SteerDelivery, SubAgentMessage};
use meridian_acp::AcpError;
use meridian_core::ids::{MessageId, RunId, ThreadId, TurnItemId};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::oneshot;

/// How a sub-agent can be reached.
struct Reach {
    /// Codex takes input for it from a client.
    direct: bool,
    /// What the agents of the conversation call it.
    name: String,
}

impl CodexThread {
    async fn reach(&self, sub_agent: &str) -> Reach {
        let params = json!({ "threadId": sub_agent });
        let reply = self.server.client.request("thread/read", params);
        // Versions that cannot say take input for every sub-agent.
        let thread = match tokio::time::timeout(HANDSHAKE_TIMEOUT, reply).await {
            Ok(Ok(mut read)) => read["thread"].take(),
            _ => serde_json::Value::Null,
        };
        let path = thread.pointer("/source/subAgent/thread_spawn/agent_path");
        Reach {
            direct: thread["canAcceptDirectInput"] != false,
            name: path
                .and_then(serde_json::Value::as_str)
                .unwrap_or(sub_agent)
                .to_owned(),
        }
    }

    /// What `pick` finds in the sub-agents of `run_id`, unless that turn is
    /// over or being stopped.
    fn pick<T>(&self, run_id: &RunId, pick: impl FnOnce(&mut Workers) -> Option<T>) -> Option<T> {
        let mut active = self.active.lock().expect("codex turn mutex poisoned");
        let active = active
            .as_mut()
            .filter(|active| active.run_id == *run_id && !*active.cancel.borrow())?;
        pick(&mut active.sub_agents)
    }

    /// Tells whoever launched `sub_agent` that the user stopped it. Codex does
    /// not, and an agent that waits for it would go on waiting.
    pub(super) async fn report_stop(&self, run_id: &RunId, sub_agent: &str) {
        let Some(parent) = self.pick(run_id, |workers| {
            let parent = workers.threads.get(sub_agent)?.parent.clone();
            Some(match parent {
                // One that is done waits for nothing.
                Some(parent) => {
                    let turn_id = workers.threads.get(&parent)?.turn_id.clone()?;
                    Some((parent, turn_id))
                }
                None => None,
            })
        }) else {
            return;
        };
        let name = self.reach(sub_agent).await.name;
        let stopped = format!(
            "The user stopped the sub-agent {name} in the app. It will not finish its task, so \
             do not wait for it or start it again."
        );
        let id = MessageId::new();
        let told = match parent {
            None if self.has_answered() => return,
            None => self.tell(run_id, id.as_str(), vec![text_input(&stopped)]),
            Some((parent, turn_id)) => {
                let reach = self.reach(&parent).await;
                if reach.direct {
                    let turn = (parent.as_str(), turn_id.as_str());
                    let input = vec![text_input(&stopped)];
                    let told = self.server.steer(turn, id.as_str(), input).await;
                    return log(told);
                }
                let parent = reach.name;
                let text = format!(
                    "{stopped} {parent} launched it: tell {parent} so with your tool for \
                     messaging sub-agents, then carry on as before."
                );
                self.tell(run_id, id.as_str(), vec![text_input(&text)])
            }
        };
        log(told.await);
    }

    /// Whether the agent is done and only its sub-agents still work.
    fn has_answered(&self) -> bool {
        let active = self.active.lock().expect("codex turn mutex poisoned");
        active.as_ref().is_none_or(|active| active.answered)
    }

    /// Has the agent pass a message on, and returns once it did.
    async fn relay(
        &self,
        run_id: &RunId,
        sub_agent: &str,
        name: &str,
        message: &SubAgentMessage<'_>,
    ) -> Result<SteerDelivery, ProviderError> {
        let (passed_on, relayed) = oneshot::channel();
        let working = self.pick(run_id, |workers| {
            let relay = Relay {
                message_id: message.id.to_string(),
                read: false,
                passed_on,
            };
            workers.relays.insert(sub_agent.to_owned(), relay);
            Some(())
        });
        if working.is_none() {
            return Ok(SteerDelivery::Unavailable);
        }
        let text = format!(
            "The user wrote the message below to the sub-agent {name} in the app. Pass it on to \
             {name} now, word for word, with your tool for messaging sub-agents, then carry on as \
             before.\n\n{}",
            message.text
        );
        let told = self.tell(run_id, message.id.as_str(), vec![text_input(&text)]);
        match told.await? {
            SteerDelivery::Accepted => {}
            SteerDelivery::Unavailable => return Ok(SteerDelivery::Unavailable),
        }
        match relayed.await {
            Ok(true) => Ok(SteerDelivery::Accepted),
            // Codex keeps it for the sub-agent, and may put that to work again.
            Ok(false) => Err(ProviderError::Unconfirmed(
                "The sub-agent was done when the agent passed this message on.".into(),
            )),
            Err(_) => Err(ProviderError::Runtime(
                "The agent did not pass this message on.".into(),
            )),
        }
    }
}

fn log(told: Result<SteerDelivery, ProviderError>) {
    if let Err(error) = told {
        tracing::warn!(%error, "codex was not told that a sub-agent was stopped");
    }
}

impl CodexProvider {
    /// The Codex thread of a conversation and what `pick` finds among the
    /// sub-agents of its running turn.
    async fn with_workers<T>(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        pick: impl FnOnce(&mut Workers) -> Option<T>,
    ) -> Option<(Arc<CodexThread>, T)> {
        let thread = self.threads.lock().await.get(thread_id).cloned()?;
        let picked = thread.pick(run_id, pick)?;
        Some((thread, picked))
    }

    pub(in super::super) async fn stop_worker(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        let running = self.with_workers(thread_id, run_id, |workers| {
            let running = workers.stop(launch)?;
            let mut launched = vec![];
            for (sub_agent, turn_id) in running {
                let own = workers.threads[&sub_agent].launch == *launch;
                launched.push((sub_agent, turn_id, own));
            }
            Some(launched)
        });
        let Some((thread, running)) = running.await else {
            return Ok(SteerDelivery::Unavailable);
        };
        let mut failure = None;
        let mut stopped = vec![];
        for (sub_agent, turn_id, own) in running {
            let params = json!({ "threadId": sub_agent, "turnId": turn_id });
            let reply = thread.server.client.request("turn/interrupt", params);
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, reply).await {
                // Those below it were launched by one that is stopped as well.
                Ok(Ok(_)) if own => stopped.push(sub_agent),
                Ok(Ok(_)) => {}
                // It ended by itself, which its own report says.
                Ok(Err(AcpError::JsonRpc(_, message)))
                    if message.starts_with("no active turn")
                        || message.starts_with("expected active turn id ") => {}
                Ok(Err(error)) => failure = Some(error.to_string()),
                Err(_) => failure = Some("Codex did not answer.".to_owned()),
            }
        }
        for sub_agent in stopped {
            thread.report_stop(run_id, &sub_agent).await;
        }
        match failure {
            None => Ok(SteerDelivery::Accepted),
            Some(error) => {
                // One that has yet to begin is no longer to be stopped.
                thread.pick(run_id, |workers| Some(workers.stopped.remove(launch)));
                Err(ProviderError::Runtime(error))
            }
        }
    }

    pub(in super::super) async fn message_worker(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
        message: SubAgentMessage<'_>,
    ) -> Result<SteerDelivery, ProviderError> {
        let running = self.with_workers(thread_id, run_id, |workers| {
            Some(workers.running_where(|_, worker| worker.launch == *launch))
        });
        let Some((thread, running)) = running.await else {
            return Ok(SteerDelivery::Unavailable);
        };
        // One call can put several sub-agents to work.
        let mut delivery = SteerDelivery::Unavailable;
        for (sub_agent, turn_id) in &running {
            let reach = thread.reach(sub_agent).await;
            let sent = if reach.direct {
                let input = vec![text_input(message.text)];
                let turn = (sub_agent.as_str(), turn_id.as_str());
                let steered = thread.server.steer(turn, message.id.as_str(), input);
                steered.await?
            } else {
                thread
                    .relay(run_id, sub_agent, &reach.name, &message)
                    .await?
            };
            if sent == SteerDelivery::Accepted {
                delivery = sent;
            }
        }
        Ok(delivery)
    }
}
