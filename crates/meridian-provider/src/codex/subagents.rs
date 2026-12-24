//! The sub-agents of a Codex turn. Each runs in a thread of its own; its work
//! goes under the tool call that launched it.

use super::router::codex_thread_id;
use super::stream::ItemStream;
use super::{CodexTurn, turn_outcome};
use crate::ProviderError;
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use meridian_core::orchestration::TerminalRunStatus;
use serde_json::{Value, json};
use std::time::Instant;

pub(super) struct SubAgent {
    launch: TurnItemId,
    stream: ItemStream,
    /// The Codex turn it is working on.
    turn_id: Option<String>,
    /// The turn it finished last. What trails that turn must not reopen it.
    ended: Option<String>,
    last_error: Option<String>,
}

/// The threads a Codex item puts to work: the ones whose activity belongs
/// under it unless they already have a place in this turn.
fn launched_threads(item: &Value) -> Vec<&str> {
    let names = match (
        item["type"].as_str(),
        item["tool"].as_str(),
        item["kind"].as_str(),
    ) {
        (
            Some("collabAgentToolCall"),
            Some("spawnAgent" | "resumeAgent" | "sendInput" | "followupTask"),
            _,
        ) => item["receiverThreadIds"].as_array().map(Vec::as_slice),
        (Some("subAgentActivity"), _, Some("started" | "interacted")) => {
            item.get("agentThreadId").map(std::slice::from_ref)
        }
        _ => None,
    };
    names
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn item_status(status: TerminalRunStatus) -> TurnItemStatus {
    match status {
        TerminalRunStatus::Completed => TurnItemStatus::Completed,
        TerminalRunStatus::Failed => TurnItemStatus::Failed,
        TerminalRunStatus::Cancelled | TerminalRunStatus::Interrupted => TurnItemStatus::Cancelled,
    }
}

impl CodexTurn {
    /// The sub-agent thread a message is from, or `None` for the
    /// conversation's own thread.
    pub(super) fn sub_agent_thread(&self, params: &Value) -> Option<String> {
        codex_thread_id(params)
            .filter(|thread| *thread != self.thread.codex_id)
            .map(str::to_owned)
    }

    /// The timeline and the running Codex turn of a thread in this turn.
    pub(super) fn thread_of(&self, sub_agent: Option<&str>) -> (&ItemStream, Option<&str>) {
        match sub_agent.and_then(|thread| self.sub_agents.get(thread)) {
            Some(agent) => (&agent.stream, agent.turn_id.as_deref()),
            None => (&self.stream, self.turn_id.as_deref()),
        }
    }

    /// Gives the threads that `item` launches a place under it. `from` is the
    /// thread the item is in.
    pub(super) fn place_launched(&mut self, from: Option<&str>, item: &Value) {
        let Some(codex_id) = item["id"].as_str() else {
            return;
        };
        for thread in launched_threads(item) {
            // A sub-agent may also message the thread that launched it.
            if thread == self.thread.codex_id || self.sub_agents.contains_key(thread) {
                continue;
            }
            let Some(launch) = self.thread_of(from).0.item_id(codex_id).cloned() else {
                return;
            };
            self.place(thread, launch);
        }
    }

    fn place(&mut self, thread: &str, launch: TurnItemId) {
        let agent = SubAgent {
            stream: self.stream.below(launch.clone()),
            launch,
            turn_id: None,
            ended: None,
            last_error: None,
        };
        self.sub_agents.insert(thread.to_owned(), agent);
    }

    /// Notes that a sub-agent works on the Codex turn `params` names. One
    /// that an earlier turn launched gets a row of its own here.
    async fn begin(&mut self, thread: &str, params: &Value) -> Result<(), ProviderError> {
        if !self.sub_agents.contains_key(thread) {
            let launch = TurnItemId::new();
            self.emit(self.stream.update(
                launch.clone(),
                TurnItemKind::ToolCall,
                TurnItemStatus::Streaming,
                Some("Sub-agent".to_owned()),
                None,
                Some(json!({ "kind": "other", "codexType": "subAgentActivity" })),
                false,
            ))
            .await?;
            self.place(thread, launch);
        }
        let turn_id = params
            .get("turnId")
            .or_else(|| params.pointer("/turn/id"))
            .and_then(Value::as_str);
        let (Some(turn_id), Some(agent)) = (turn_id, self.sub_agents.get_mut(thread)) else {
            return Ok(());
        };
        // The turn lasts until its sub-agents are done, so one that is done
        // must not count as working again.
        if [&agent.turn_id, &agent.ended]
            .into_iter()
            .any(|known| known.as_deref() == Some(turn_id))
        {
            return Ok(());
        }
        agent.turn_id = Some(turn_id.to_owned());
        agent.last_error = None;
        let launch = agent.launch.clone();
        // The user may stop the turn at any time. Either that finds the
        // sub-agent here, or the sub-agent finds the turn stopped.
        let stopped = {
            let mut active = self
                .thread
                .active
                .lock()
                .expect("codex turn mutex poisoned");
            if let Some(active) = active.as_mut() {
                active
                    .sub_agents
                    .insert(thread.to_owned(), turn_id.to_owned());
            }
            *self.cancel.borrow()
        };
        if stopped {
            self.thread
                .server
                .interrupt(thread.to_owned(), turn_id.to_owned());
        }
        self.show_launch(launch, TurnItemStatus::Streaming).await
    }

    /// A launch shows as running for as long as its sub-agent works, which
    /// is longer than the tool call that started it.
    async fn show_launch(
        &self,
        launch: TurnItemId,
        status: TurnItemStatus,
    ) -> Result<(), ProviderError> {
        let kind = TurnItemKind::ToolCall;
        self.emit(
            self.stream
                .update(launch, kind, status, None, None, None, false),
        )
        .await
    }

    /// Records what a sub-agent reports. Its turn, plan and context are its
    /// own and never the conversation's.
    pub(super) async fn on_sub_agent_notification(
        &mut self,
        thread: &str,
        method: &str,
        params: Value,
        received_at: Instant,
    ) -> Result<(), ProviderError> {
        if method == "serverRequest/resolved" {
            return self.withdraw(&params["requestId"]).await;
        }
        let ended = |agent: &SubAgent| {
            agent.ended.is_some() && agent.ended.as_deref() == params["turnId"].as_str()
        };
        if self.sub_agents.get(thread).is_some_and(ended) {
            return Ok(());
        }
        match method {
            "turn/started" => self.begin(thread, &params).await,
            "turn/completed" => self.end(thread, &params["turn"]).await,
            // A closed thread reports nothing more, the end of its turn included.
            "thread/closed" => {
                let turn = self
                    .sub_agents
                    .get(thread)
                    .and_then(|agent| agent.turn_id.clone());
                match turn {
                    Some(id) => {
                        self.end(thread, &json!({ "id": id, "status": "interrupted" }))
                            .await
                    }
                    None => Ok(()),
                }
            }
            "error" => {
                if params["willRetry"].as_bool() != Some(true)
                    && let Some(message) = params.pointer("/error/message").and_then(Value::as_str)
                    && let Some(agent) = self.sub_agents.get_mut(thread)
                {
                    agent.last_error = Some(message.to_owned());
                }
                Ok(())
            }
            "turn/plan/updated" => self.advance(thread, method, &params, received_at).await,
            _ if method.starts_with("item/") => {
                self.advance(thread, method, &params, received_at).await
            }
            _ => Ok(()),
        }
    }

    async fn advance(
        &mut self,
        thread: &str,
        method: &str,
        params: &Value,
        received_at: Instant,
    ) -> Result<(), ProviderError> {
        self.begin(thread, params).await?;
        if let Some(agent) = self.sub_agents.get_mut(thread) {
            agent
                .stream
                .on_notification(method, params, received_at)
                .await?;
        }
        self.place_launched(Some(thread), &params["item"]);
        Ok(())
    }

    async fn end(&mut self, thread: &str, turn: &Value) -> Result<(), ProviderError> {
        let turn_id = turn["id"].as_str();
        let Some(agent) = self
            .sub_agents
            .get_mut(thread)
            .filter(|agent| agent.turn_id.is_some() && agent.turn_id.as_deref() == turn_id)
        else {
            return Ok(());
        };
        agent.ended = agent.turn_id.take();
        let launch = agent.launch.clone();
        let (status, error) = turn_outcome(turn, false, agent.last_error.take());
        agent.stream.settle_open_items(status).await?;
        if let Some(error) = error {
            agent
                .stream
                .emit(agent.stream.update(
                    TurnItemId::new(),
                    TurnItemKind::Error,
                    TurnItemStatus::Failed,
                    None,
                    Some(error),
                    None,
                    false,
                ))
                .await?;
        }
        if let Some(active) = self
            .thread
            .active
            .lock()
            .expect("codex turn mutex poisoned")
            .as_mut()
        {
            active.sub_agents.remove(thread);
        }
        self.show_launch(launch, item_status(status)).await
    }

    /// Whether a sub-agent is at work.
    pub(super) fn sub_agents_work(&self) -> bool {
        self.sub_agents
            .values()
            .any(|agent| agent.turn_id.is_some())
    }

    /// Closes what sub-agents still have open when the turn ends.
    pub(super) async fn settle_sub_agents(
        &mut self,
        status: TerminalRunStatus,
    ) -> Result<(), ProviderError> {
        for (_, mut agent) in std::mem::take(&mut self.sub_agents) {
            agent.stream.settle_open_items(status).await?;
            if agent.turn_id.is_some() {
                self.show_launch(agent.launch, item_status(status)).await?;
            }
        }
        Ok(())
    }

    /// The sub-agent thread behind a request, with a place in this turn.
    pub(super) async fn asking_sub_agent(
        &mut self,
        params: &Value,
    ) -> Result<Option<String>, ProviderError> {
        let thread = self.sub_agent_thread(params);
        if let Some(thread) = &thread {
            self.begin(thread, params).await?;
        }
        Ok(thread)
    }
}
