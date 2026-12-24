//! The sub-agents of a Codex turn. Each runs in a thread of its own; its work
//! goes under the tool call that launched it.

mod control;

use super::router::codex_thread_id;
use super::stream::ItemStream;
use super::{CodexTurn, turn_outcome};
use crate::ProviderError;
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use meridian_core::orchestration::TerminalRunStatus;
use serde_json::{Value, json};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use tokio::sync::oneshot;

pub(super) struct SubAgent {
    launch: TurnItemId,
    stream: ItemStream,
    /// The Codex turn it is working on.
    turn_id: Option<String>,
    /// The turn it finished last. What trails that turn must not reopen it.
    ended: Option<String>,
    last_error: Option<String>,
}

/// Where a sub-agent stands, for whoever wants to stop or message it.
struct Worker {
    launch: TurnItemId,
    /// The sub-agent thread that launched it, unless the agent itself did.
    parent: Option<String>,
    /// The Codex turn it is working on.
    turn_id: Option<String>,
    /// It has finished a turn before.
    ended: bool,
}

/// The sub-agents of a running turn, by Codex thread id.
#[derive(Default)]
pub(super) struct Workers {
    threads: HashMap<String, Worker>,
    /// Launches under way whose sub-agents Codex has yet to name.
    launching: HashSet<TurnItemId>,
    /// The launches whose sub-agents the user stopped. One of them can still
    /// begin after that: a launch is shown before its sub-agent starts.
    stopped: HashSet<TurnItemId>,
    /// Messages the agent is asked to pass on, by the thread they are for.
    relays: HashMap<String, Relay>,
}

/// A message on its way through the agent of the conversation.
struct Relay {
    message_id: String,
    /// The agent has read what it is asked. Whatever it wrote to the
    /// sub-agent before that was something else.
    read: bool,
    /// Told whether the sub-agent was at work when the agent wrote to it.
    passed_on: oneshot::Sender<bool>,
}

impl Workers {
    /// The Codex turns running now, as thread id and turn id.
    pub(super) fn running(&self) -> Vec<(String, String)> {
        self.running_where(|_, _| true)
    }

    fn running_where(&self, take: impl Fn(&str, &Worker) -> bool) -> Vec<(String, String)> {
        self.threads
            .iter()
            .filter(|(thread, worker)| take(thread, worker))
            .filter_map(|(thread, worker)| Some((thread.clone(), worker.turn_id.clone()?)))
            .collect()
    }

    /// Whether `launch` started the sub-agent `thread` or one above it.
    fn is_below(&self, thread: &str, launch: &TurnItemId) -> bool {
        let mut next = self.threads.get(thread);
        while let Some(worker) = next {
            if worker.launch == *launch {
                return true;
            }
            let parent = worker.parent.as_ref();
            next = parent.and_then(|parent| self.threads.get(parent));
        }
        false
    }

    /// Notes that `thread` works on `turn_id`. Returns whether the user
    /// stopped it before it began.
    fn begin(&mut self, thread: &str, turn_id: &str) -> bool {
        let Some(worker) = self.threads.get_mut(thread) else {
            return false;
        };
        worker.turn_id = Some(turn_id.to_owned());
        if worker.ended {
            // Its agent gave it more to do after it was stopped.
            self.stopped.remove(&worker.launch);
            return false;
        }
        let mut stopped = self.stopped.iter();
        stopped.any(|launch| self.is_below(thread, launch))
    }

    /// Notes that the agent read the message `id`.
    fn read(&mut self, id: &str) {
        let mut relays = self.relays.values_mut();
        if let Some(relay) = relays.find(|relay| relay.message_id == id) {
            relay.read = true;
        }
    }

    /// Notes that the agent wrote to `thread`.
    fn passed_on(&mut self, thread: &str) {
        let worker = self.threads.get(thread);
        let works = worker.is_some_and(|worker| worker.turn_id.is_some());
        if let Entry::Occupied(relay) = self.relays.entry(thread.to_owned())
            && relay.get().read
        {
            let _ = relay.remove().passed_on.send(works);
        }
    }

    fn end(&mut self, thread: &str) {
        if let Some(worker) = self.threads.get_mut(thread) {
            worker.turn_id = None;
            worker.ended = true;
        }
    }

    /// Notes that the user stopped what `launch` started and returns the
    /// turns to interrupt, or `None` if all of it is done.
    fn stop(&mut self, launch: &TurnItemId) -> Option<Vec<(String, String)>> {
        let mut running = self.running_where(|thread, _| self.is_below(thread, launch));
        // One that has yet to begin is stopped when it does.
        let mut threads = self.threads.values();
        let awaited = self.launching.contains(launch)
            || threads.any(|worker| worker.launch == *launch && !worker.ended);
        if running.is_empty() && !awaited {
            return None;
        }
        // The sub-agent itself goes first, so it launches no more.
        running.sort_by_key(|(thread, _)| self.threads[thread].launch != *launch);
        self.stopped.insert(launch.clone());
        Some(running)
    }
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

/// Whether a call to a multi-agent tool is about to start a sub-agent.
fn launches(item: &Value) -> bool {
    item["tool"] == "spawnAgent" && item["status"] == "inProgress"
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

    /// Follows a message the agent is asked to pass on: the agent reads it,
    /// and then writes to the sub-agent.
    pub(super) fn on_relayed(&self, item: &Value) {
        match item["type"].as_str() {
            Some("userMessage") => {
                if let Some(id) = item["clientId"].as_str() {
                    self.workers(|workers| workers.read(id));
                }
            }
            Some("subAgentActivity") if item["kind"] == "interacted" => {
                if let Some(thread) = item["agentThreadId"].as_str() {
                    self.workers(|workers| workers.passed_on(thread));
                }
            }
            _ => {}
        }
    }

    /// Gives the threads that `item` launches a place under it. `from` is the
    /// thread the item is in.
    pub(super) fn place_launched(&mut self, from: Option<&str>, item: &Value) {
        let Some(codex_id) = item["id"].as_str() else {
            return;
        };
        if item["type"] == "collabAgentToolCall"
            && let Some(launch) = self.thread_of(from).0.item_id(codex_id).cloned()
        {
            self.workers(|workers| match launches(item) {
                true => workers.launching.insert(launch),
                false => workers.launching.remove(&launch),
            });
        }
        for thread in launched_threads(item) {
            // A sub-agent may also message the thread that launched it.
            if thread == self.thread.codex_id || self.sub_agents.contains_key(thread) {
                continue;
            }
            let Some(launch) = self.thread_of(from).0.item_id(codex_id).cloned() else {
                return;
            };
            self.place(thread, launch, from);
        }
    }

    fn place(&mut self, thread: &str, launch: TurnItemId, parent: Option<&str>) {
        self.workers(|workers| {
            let worker = Worker {
                launch: launch.clone(),
                parent: parent.map(str::to_owned),
                turn_id: None,
                ended: false,
            };
            workers.threads.insert(thread.to_owned(), worker);
        });
        let agent = SubAgent {
            stream: self.stream.below(launch.clone()),
            launch,
            turn_id: None,
            ended: None,
            last_error: None,
        };
        self.sub_agents.insert(thread.to_owned(), agent);
    }

    /// Shares a change with whoever stops or messages a sub-agent.
    fn workers<T>(&self, change: impl FnOnce(&mut Workers) -> T) -> Option<T> {
        let mut active = self
            .thread
            .active
            .lock()
            .expect("codex turn mutex poisoned");
        active.as_mut().map(|active| change(&mut active.sub_agents))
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
            self.place(thread, launch, None);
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
        // The user may stop the turn or the sub-agent at any time. Either
        // that finds the sub-agent here, or the sub-agent finds itself stopped.
        let cancelled = *self.cancel.borrow();
        let (stopped, reported) = self
            .workers(|workers| {
                let stopped = workers.begin(thread, turn_id);
                (stopped, stopped && workers.stopped.contains(&launch))
            })
            .unwrap_or_default();
        if stopped || cancelled {
            self.thread
                .server
                .interrupt(thread.to_owned(), turn_id.to_owned());
        }
        if reported && !cancelled {
            let (conversation, thread) = (self.thread.clone(), thread.to_owned());
            let run_id = self.stream.run_id().clone();
            tokio::spawn(async move { conversation.report_stop(&run_id, &thread).await });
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
        self.workers(|workers| workers.end(thread));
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
