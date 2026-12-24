//! Sub-agents in sessions of their own, as ACP's draft of sub-agent sessions
//! has them. Each is announced on the session that launched it, says whether a
//! client may cancel it, and reports when it is idle. The agent can answer the
//! prompt while they work and go on once they are done, so the turn stays
//! open until then.
//!
//! An agent that runs sub-agents inside its own session is told apart in
//! [`super::subagents`].

use super::TurnState;
use super::tool_calls::ToolCall;
use crate::{ProviderError, SteerDelivery};
use meridian_core::domain::TurnItemStatus;
use meridian_core::ids::TurnItemId;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// How Claude Code, when asked to, says whether it is at work. It is idle only
/// once its sub-agents are done and it has dealt with what they reported.
pub(super) const STATE_METHOD: &str = "_claude/sdkMessage";

/// What `session/new` and `session/load` carry to be told so.
pub(super) fn session_meta() -> Value {
    json!({ "claudeCode": { "emitRawSDKMessages": [
        { "type": "system", "subtype": "session_state_changed" }
    ] } })
}

/// What a child session is, which holds for as long as the agent's session.
/// Later reports leave out what has not changed, also in a later turn.
#[derive(Clone)]
pub(super) struct Announced {
    /// The session that launched it.
    parent: String,
    title: Option<String>,
    cancellable: bool,
}

struct Child {
    announced: Announced,
    /// The key of the call that launched it among the turn's tool calls.
    launch: Option<String>,
    running: bool,
    /// It was at work during this turn.
    worked: bool,
    /// How it ended, once it is not running.
    ended: TurnItemStatus,
}

impl Child {
    fn new(announced: Announced) -> Self {
        Self {
            announced,
            launch: None,
            running: false,
            worked: false,
            ended: TurnItemStatus::Completed,
        }
    }
}

/// The child sessions a turn hears of, by session id.
#[derive(Default)]
pub(super) struct Children {
    sessions: HashMap<String, Child>,
    /// Whether the agent is at work, for one that says.
    at_work: Option<bool>,
}

impl Children {
    /// Those `announced` in earlier turns, none of them at work.
    pub(super) fn of(announced: &HashMap<String, Announced>) -> Self {
        let child =
            |(session, known): (&String, &Announced)| (session.clone(), Child::new(known.clone()));
        Self {
            sessions: announced.iter().map(child).collect(),
            at_work: None,
        }
    }

    pub(super) fn knows(&self, session: &str) -> bool {
        self.sessions.contains_key(session)
    }

    /// Whether the turn has to stay open after its prompt returned: a
    /// sub-agent works, or the agent has yet to deal with one that did.
    pub(super) fn busy(&self) -> bool {
        self.sessions.values().any(|child| child.running)
            || (self.at_work == Some(true) && self.sessions.values().any(|child| child.worked))
    }

    /// Takes what the agent says about its own state.
    pub(super) fn report_state(&mut self, params: &Value) {
        let message = &params["message"];
        if message["subtype"] == "session_state_changed" {
            self.at_work = Some(message["state"] != "idle");
        }
    }

    /// Whether `call` launched a sub-agent that works.
    pub(super) fn runs(&self, call: &str) -> bool {
        self.launched_by(call).is_some_and(|child| child.running)
    }

    /// The status of `call`, if it launched a sub-agent. The call itself
    /// returns as soon as the sub-agent has started.
    pub(super) fn status_of(&self, call: &str) -> Option<TurnItemStatus> {
        self.launched_by(call).map(|child| match child.running {
            true => TurnItemStatus::Streaming,
            false => child.ended.clone(),
        })
    }

    /// Marks the payload of `call` with what it launched.
    pub(super) fn describe(&self, call: &str, payload: &mut Map<String, Value>) {
        if let Some(child) = self.launched_by(call) {
            payload.insert("launchesAgent".to_owned(), json!(true));
            let stoppable = child.running && child.announced.cancellable;
            payload.insert("stoppable".to_owned(), json!(stoppable));
        }
    }

    fn launched_by(&self, call: &str) -> Option<&Child> {
        let mut children = self.sessions.values();
        children.find(|child| child.launch.as_deref() == Some(call))
    }

    /// The running sessions that may be cancelled and that `take` picks.
    fn cancellable(&self, take: impl Fn(&str, &Child) -> bool) -> Vec<String> {
        self.sessions
            .iter()
            .filter(|(session, child)| {
                child.running && child.announced.cancellable && take(session, child)
            })
            .map(|(session, _)| session.clone())
            .collect()
    }

    /// Whether `session` is `ancestor` or was launched below it.
    fn is_below(&self, session: &str, ancestor: &str) -> bool {
        // A child is announced after its parent, so this walk ends.
        let mut next = Some(session);
        while let Some(session) = next {
            if session == ancestor {
                return true;
            }
            let child = self.sessions.get(session);
            next = child.map(|child| child.announced.parent.as_str());
        }
        false
    }
}

/// How a sub-agent that went idle ended.
fn outcome(stop_reason: Option<&str>) -> TurnItemStatus {
    match stop_reason {
        Some("cancelled") => TurnItemStatus::Cancelled,
        None | Some("end_turn" | "max_tokens" | "max_turn_requests") => TurnItemStatus::Completed,
        Some(_) => TurnItemStatus::Failed,
    }
}

impl TurnState {
    /// Takes a `subagent_update` that the session `parent` sent.
    pub(super) async fn on_child_report(
        &mut self,
        parent: &str,
        update: &Value,
    ) -> Result<(), ProviderError> {
        let Some(session) = update["sessionId"].as_str() else {
            return Ok(());
        };
        let child = self
            .children
            .sessions
            .entry(session.to_owned())
            .or_insert_with(|| {
                Child::new(Announced {
                    parent: parent.to_owned(),
                    title: None,
                    cancellable: false,
                })
            });
        if let Some(title) = update["title"].as_str() {
            child.announced.title = Some(title.to_owned());
        }
        if let Some(capabilities) = update.get("capabilities") {
            child.announced.cancellable = capabilities["cancel"].is_object();
        }
        self.session
            .children
            .lock()
            .expect("ACP children mutex poisoned")
            .insert(session.to_owned(), child.announced.clone());
        let mut ended = false;
        if let Some(state) = update["state"]["state"].as_str() {
            let running = state != "idle";
            ended = child.running && !running;
            child.running = running;
            child.worked |= running;
            if !running {
                child.ended = outcome(update["state"]["stopReason"].as_str());
            }
        }
        // One just announced is shown once a message names its launch.
        let Some(launch) = child.launch.clone() else {
            if ended {
                self.child_launch(session).await?;
            }
            return Ok(());
        };
        if ended {
            self.settle_subagent(&launch, None).await?;
            self.close_calls(&launch).await?;
            // What the agent says once it hears of the end is a new reply.
            self.settle_reasoning().await?;
            self.message = None;
        }
        self.emit_tool(&launch).await
    }

    /// The calls of the sub-agents at work: their launches and what they made.
    pub(super) fn calls_at_work(&self) -> HashSet<String> {
        let launches: HashSet<&TurnItemId> = self
            .tools
            .iter()
            .filter(|(call, _)| self.children.runs(call))
            .map(|(_, tool)| &tool.item_id)
            .collect();
        let at_work = |call: &str, parent: Option<&TurnItemId>| {
            self.children.runs(call) || parent.is_some_and(|parent| launches.contains(parent))
        };
        self.tools
            .iter()
            .filter(|(call, tool)| at_work(call, tool.parent.as_ref()))
            .map(|(call, _)| call.clone())
            .collect()
    }

    /// Ends what a sub-agent that is over still had open, the way it ended.
    async fn close_calls(&mut self, launch: &str) -> Result<(), ProviderError> {
        let Some(ended) = self.children.status_of(launch) else {
            return Ok(());
        };
        let status = match ended {
            TurnItemStatus::Cancelled => "cancelled",
            TurnItemStatus::Failed => "failed",
            _ => "completed",
        };
        let Some(launch) = self.tools.get(launch) else {
            return Ok(());
        };
        let launch = Some(launch.item_id.clone());
        let open = self
            .tools
            .iter()
            .filter(|(call, tool)| tool.parent == launch && !self.children.runs(call))
            .filter(|(call, _)| self.tool_status(call).is_open())
            .map(|(call, _)| call.clone())
            .collect::<Vec<_>>();
        for call in open {
            if let Some(tool) = self.tools.get_mut(&call) {
                tool.payload.insert("status".to_owned(), json!(status));
            }
            self.emit_tool(&call).await?;
        }
        Ok(())
    }

    /// Takes a `session_message`. The one a launch sends is named after its
    /// tool call, which ties the new session to it.
    pub(super) async fn on_session_message(&mut self, update: &Value) -> Result<(), ProviderError> {
        let (Some(recipient), Some(call)) = (
            update["recipientSessionId"].as_str(),
            update["messageId"].as_str(),
        ) else {
            return Ok(());
        };
        let known = self.tools.contains_key(call);
        match self.children.sessions.get_mut(recipient) {
            Some(child) if known && child.launch.is_none() => {
                child.launch = Some(call.to_owned());
                self.emit_tool(call).await
            }
            _ => Ok(()),
        }
    }

    /// Records what a child session reports.
    pub(super) async fn on_child_update(
        &mut self,
        session: &str,
        update: &Value,
    ) -> Result<(), ProviderError> {
        let launch = self.child_launch(session).await?;
        self.on_subagent_update(&launch, update).await
    }

    /// The call that launched `session`. One that no message named gets a row
    /// of its own.
    pub(super) async fn child_launch(&mut self, session: &str) -> Result<String, ProviderError> {
        let Some(child) = self.children.sessions.get(session) else {
            return Ok(session.to_owned());
        };
        if let Some(launch) = &child.launch {
            return Ok(launch.clone());
        }
        let title = child.announced.title.clone();
        let title = title.unwrap_or_else(|| "Sub-agent".to_owned());
        let above = self.children.sessions.get(&child.announced.parent);
        let parent = above
            .and_then(|above| above.launch.as_ref())
            .and_then(|launch| self.tools.get(launch))
            .map(|tool| tool.item_id.clone());
        let payload = Map::from_iter([
            ("toolCallId".to_owned(), json!(session)),
            ("title".to_owned(), json!(title)),
        ]);
        let tool = ToolCall {
            item_id: TurnItemId::new(),
            parent,
            payload,
        };
        self.tools.insert(session.to_owned(), tool);
        if let Some(child) = self.children.sessions.get_mut(session) {
            child.launch = Some(session.to_owned());
        }
        self.emit_tool(session).await?;
        Ok(session.to_owned())
    }

    /// Cancels the sub-agent that the item `launch` shows, and those below it.
    pub(super) async fn stop_child(
        &mut self,
        launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        let shows = |child: &Child| {
            let tool = child.launch.as_ref().and_then(|call| self.tools.get(call));
            tool.is_some_and(|tool| tool.item_id == *launch)
        };
        let mut sessions = self.children.sessions.iter();
        let Some((target, _)) = sessions.find(|(_, child)| shows(child)) else {
            return Ok(SteerDelivery::Unavailable);
        };
        let target = target.clone();
        let below = self
            .children
            .cancellable(|session, _| self.children.is_below(session, &target));
        if below.is_empty() {
            return Ok(SteerDelivery::Unavailable);
        }
        self.cancel_sessions(below).await?;
        Ok(SteerDelivery::Accepted)
    }

    /// Cancels every sub-agent, when the user stops the turn.
    pub(super) async fn cancel_children(&mut self) -> Result<(), ProviderError> {
        let all = self.children.cancellable(|_, _| true);
        self.cancel_sessions(all).await
    }

    async fn cancel_sessions(&self, sessions: Vec<String>) -> Result<(), ProviderError> {
        for session in sessions {
            self.session
                .client
                .cancel(&session)
                .await
                .map_err(|error| self.session.failure("session/cancel failed", error))?;
        }
        Ok(())
    }
}
