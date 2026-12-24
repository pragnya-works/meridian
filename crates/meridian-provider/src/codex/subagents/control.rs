use super::super::CodexProvider;
use super::super::app_server::HANDSHAKE_TIMEOUT;
use super::super::thread::CodexThread;
use super::super::turn::text_input;
use super::{Relay, Workers};
use crate::ProviderError;
use crate::driver::{SteerDelivery, SubAgentMessage};
use meridian_acp::AcpError;
use meridian_core::ids::{MessageId, RunId, ThreadId, TurnItemId};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::oneshot;

struct Reach {
    direct: bool,
    name: String,
}

impl CodexThread {
    async fn reach(&self, sub_agent: &str) -> Reach {
        let params = json!({ "threadId": sub_agent });
        let reply = self.server.client.request("thread/read", params);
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

    fn pick<T>(&self, run_id: &RunId, pick: impl FnOnce(&mut Workers) -> Option<T>) -> Option<T> {
        let mut active = self.active.lock().expect("codex turn mutex poisoned");
        let active = active
            .as_mut()
            .filter(|active| active.run_id == *run_id && !*active.cancel.borrow())?;
        pick(&mut active.sub_agents)
    }

    pub(super) async fn report_stop(&self, run_id: &RunId, sub_agent: &str) {
        let Some(parent) = self.pick(run_id, |workers| {
            let parent = workers.threads.get(sub_agent)?.parent.clone();
            Some(match parent {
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

    fn has_answered(&self) -> bool {
        let active = self.active.lock().expect("codex turn mutex poisoned");
        active.as_ref().is_none_or(|active| active.answered)
    }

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
    async fn with_workers<T>(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        pick: impl FnOnce(&mut Workers) -> Option<T>,
    ) -> Option<(Arc<CodexThread>, T)> {
        let thread = self.threads.get(thread_id).await?;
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
                Ok(Ok(_)) if own => stopped.push(sub_agent),
                Ok(Ok(_)) => {}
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
