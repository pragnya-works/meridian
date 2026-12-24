//! Sub-agents in sessions of their own. A turn hears which launched which,
//! when each works, and what each does, and stays open until all are done and
//! the agent has dealt with what they reported: an agent can answer the prompt
//! while its sub-agents work and go on once they finish.
//!
//! Two protocols report them: ACP's draft of sub-agent sessions, read here,
//! and OpenCode's extension, read in [`super::opencode`]. What a user asks of
//! one is in [`super::child_control`].
//!
//! An agent that runs sub-agents inside its own session is told apart in
//! [`super::subagents`].

use super::TurnState;
use super::opencode::Wake;
use super::tool_calls::ToolCall;
use crate::ProviderError;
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

/// The protocol a child session is reported in, which says how it is ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Protocol {
    /// ACP's draft: `session/cancel` ends one.
    Draft,
    /// OpenCode's extension: `session/close` ends one. With `steers` it also
    /// takes messages, and says whether its parent still works.
    OpenCode { steers: bool },
}

/// What a child session is, which holds for as long as the agent's session.
/// Later reports leave out what has not changed, also in a later turn.
#[derive(Clone)]
pub(super) struct Announced {
    /// The session that launched it.
    pub(super) parent: String,
    pub(super) title: Option<String>,
    pub(super) cancellable: bool,
    pub(super) protocol: Protocol,
}

pub(super) struct Child {
    pub(super) announced: Announced,
    /// The key of the call that launched it among the turn's tool calls.
    pub(super) launch: Option<String>,
    pub(super) running: bool,
    /// It was at work during this turn.
    worked: bool,
    /// How it ended, once it is not running.
    ended: TurnItemStatus,
    /// The user stopped it, so it is ended again if it starts over.
    pub(super) stopping: bool,
    /// Updates that wait for the call that launched it to be known.
    pub(super) held: Vec<Value>,
}

impl Child {
    fn new(announced: Announced) -> Self {
        Self {
            announced,
            launch: None,
            running: false,
            worked: false,
            ended: TurnItemStatus::Completed,
            stopping: false,
            held: Vec::new(),
        }
    }
}

/// The child sessions a turn hears of, by session id.
#[derive(Default)]
pub(super) struct Children {
    pub(super) sessions: HashMap<String, Child>,
    /// Whether the agent is at work, for one that says.
    at_work: Option<bool>,
    /// What an agent that does not say may still do with a finished
    /// sub-agent's report.
    pub(super) wake: Wake,
}

impl Children {
    /// Those `announced` in earlier turns, none of them at work.
    pub(super) fn of(announced: &HashMap<String, Announced>) -> Self {
        let child =
            |(session, known): (&String, &Announced)| (session.clone(), Child::new(known.clone()));
        Self {
            sessions: announced.iter().map(child).collect(),
            ..Self::default()
        }
    }

    pub(super) fn knows(&self, session: &str) -> bool {
        self.sessions.contains_key(session)
    }

    pub(super) fn was_launched_by(&self, call: &str) -> bool {
        self.launched_by(call).is_some()
    }

    /// Whether `session` reports its work as OpenCode's child updates.
    pub(super) fn is_opencode(&self, session: &str) -> bool {
        let child = self.sessions.get(session);
        child.is_some_and(|child| child.announced.protocol != Protocol::Draft)
    }

    /// Whether stopped sub-agents have yet to say they ended, or the agent may
    /// still answer to it. Only OpenCode tells the two ends of a stop apart.
    pub(super) fn drains(&self) -> bool {
        let opencode = |child: &Child| child.announced.protocol != Protocol::Draft;
        let at_work = |child: &Child| child.running && opencode(child);
        self.wake.pending() || self.sessions.values().any(at_work)
    }

    pub(super) fn any_running(&self) -> bool {
        self.sessions.values().any(|child| child.running)
    }

    /// Whether the turn has to stay open after its prompt returned: a
    /// sub-agent works, or the agent has yet to deal with one that did.
    pub(super) fn busy(&self) -> bool {
        let worked = || self.sessions.values().any(|child| child.worked);
        self.any_running() || self.wake.pending() || (self.at_work == Some(true) && worked())
    }

    /// Takes what the agent says about its own state.
    pub(super) fn report_state(&mut self, params: &Value) {
        let message = &params["message"];
        if message["subtype"] == "session_state_changed" {
            self.at_work = Some(message["state"] != "idle");
        }
    }

    /// The child session, recorded as `announced` if it was not known.
    pub(super) fn announce(&mut self, session: &str, announced: Announced) -> &mut Child {
        let below_stopped = self
            .sessions
            .get(&announced.parent)
            .is_some_and(|parent| parent.stopping);
        self.sessions.entry(session.to_owned()).or_insert_with(|| {
            let mut child = Child::new(announced);
            child.stopping = below_stopped;
            child
        })
    }

    /// `session` and the sessions above it, the nearest first.
    pub(super) fn ancestry<'a>(&'a self, session: &'a str) -> impl Iterator<Item = &'a str> {
        // A child is announced after its parent, so this walk ends.
        std::iter::successors(Some(session), |session| {
            let child = self.sessions.get(*session)?;
            Some(child.announced.parent.as_str())
        })
    }

    /// Whether `session` is `ancestor` or was launched below it.
    pub(super) fn is_below(&self, session: &str, ancestor: &str) -> bool {
        self.ancestry(session).any(|above| above == ancestor)
    }

    /// Whether `session` or a sub-agent below it works.
    fn works(&self, session: &str) -> bool {
        let mut sessions = self.sessions.iter();
        sessions.any(|(other, child)| child.running && self.is_below(other, session))
    }

    fn launched_by(&self, call: &str) -> Option<(&str, &Child)> {
        self.sessions
            .iter()
            .find(|(_, child)| child.launch.as_deref() == Some(call))
            .map(|(session, child)| (session.as_str(), child))
    }

    /// Whether `call` launched a sub-agent that works, itself or through one
    /// of its own.
    pub(super) fn runs(&self, call: &str) -> bool {
        let launched = self.launched_by(call);
        launched.is_some_and(|(session, _)| self.works(session))
    }

    /// The status of `call`, if it launched a sub-agent. The call itself
    /// returns as soon as the sub-agent has started.
    pub(super) fn status_of(&self, call: &str) -> Option<TurnItemStatus> {
        self.launched_by(call)
            .map(|(session, child)| match self.works(session) {
                true => TurnItemStatus::Streaming,
                false => child.ended.clone(),
            })
    }

    /// Marks the payload of `call` with what it launched.
    pub(super) fn describe(&self, call: &str, payload: &mut Map<String, Value>) {
        let Some((session, child)) = self.launched_by(call) else {
            return;
        };
        payload.insert("launchesAgent".to_owned(), json!(true));
        let stoppable = self.sessions.iter().any(|(other, below)| {
            below.running && below.announced.cancellable && self.is_below(other, session)
        });
        payload.insert("stoppable".to_owned(), json!(stoppable));
        if let Protocol::OpenCode { steers } = child.announced.protocol {
            payload.insert("messageable".to_owned(), json!(steers && child.running));
            // The call is named after its tool and returns a note to the
            // model. The sub-agent's own name and replies say more.
            if let Some(title) = &child.announced.title {
                payload.insert("title".to_owned(), json!(title));
            }
            payload.remove("content");
        }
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
        let child = self.children.announce(
            session,
            Announced {
                parent: parent.to_owned(),
                title: None,
                cancellable: false,
                protocol: Protocol::Draft,
            },
        );
        if let Some(title) = update["title"].as_str() {
            child.announced.title = Some(title.to_owned());
        }
        if let Some(capabilities) = update.get("capabilities") {
            child.announced.cancellable = capabilities["cancel"].is_object();
        }
        self.remember_child(session);
        match update["state"]["state"].as_str() {
            Some("idle") => {
                let ended = outcome(update["state"]["stopReason"].as_str());
                self.child_stopped(session, ended).await
            }
            Some(_) => self.child_started(session).await,
            // One just announced is shown once a message names its launch.
            None => self.emit_above(session).await,
        }
    }

    /// Keeps what the session is for the turns that follow.
    pub(super) fn remember_child(&mut self, session: &str) {
        if let Some(child) = self.children.sessions.get(session) {
            self.session
                .children
                .lock()
                .expect("ACP children mutex poisoned")
                .insert(session.to_owned(), child.announced.clone());
        }
    }

    pub(super) async fn child_started(&mut self, session: &str) -> Result<(), ProviderError> {
        let Some(child) = self.children.sessions.get_mut(session) else {
            return Ok(());
        };
        let was_running = std::mem::replace(&mut child.running, true);
        child.worked = true;
        // OpenCode says a sub-agent runs only as it starts to, also right
        // after saying it was created, when ending it may have come too soon.
        let starts = !was_running || child.announced.protocol != Protocol::Draft;
        if starts
            && child.stopping
            && child.announced.cancellable
            && let Err(error) = self.end_sessions(vec![session.to_owned()]).await
        {
            tracing::warn!(%error, "could not end a stopped sub-agent that started again");
        }
        self.emit_above(session).await
    }

    /// The sub-agent is no longer at work.
    pub(super) async fn child_stopped(
        &mut self,
        session: &str,
        ended: TurnItemStatus,
    ) -> Result<(), ProviderError> {
        let Some(child) = self.children.sessions.get_mut(session) else {
            return Ok(());
        };
        let was_running = std::mem::replace(&mut child.running, false);
        child.ended = ended;
        if !was_running {
            return self.emit_above(session).await;
        }
        let protocol = child.announced.protocol;
        if protocol == (Protocol::OpenCode { steers: true }) {
            self.children.wake.arm();
        }
        // One that no message named is shown all the same, and so is what it
        // did while its launch was unknown.
        let launch = self.child_launch(session).await?;
        self.release_held(session).await?;
        self.settle_subagent(&launch, None).await?;
        self.close_calls(&launch).await?;
        self.withdraw_requests(&launch).await?;
        // What an agent of the draft says once it hears of the end is a new
        // reply. OpenCode's message ids mark its own.
        if protocol == Protocol::Draft {
            self.settle_reasoning().await?;
            self.message = None;
        }
        self.emit_above(session).await
    }

    /// Takes back what the sub-agent behind `launch` still asked of the user.
    async fn withdraw_requests(&mut self, launch: &str) -> Result<(), ProviderError> {
        let Some(item_id) = self.tools.get(launch).map(|tool| tool.item_id.clone()) else {
            return Ok(());
        };
        self.approvals.withdraw_below(&item_id).await?;
        self.input.withdraw_below(&item_id).await
    }

    /// Records the launches of `session` and of those above it, whose state
    /// follows theirs.
    pub(super) async fn emit_above(&mut self, session: &str) -> Result<(), ProviderError> {
        let launches = self
            .children
            .ancestry(session)
            .filter_map(|session| self.children.sessions.get(session)?.launch.clone())
            .collect::<Vec<_>>();
        for launch in launches {
            self.emit_tool(&launch).await?;
        }
        Ok(())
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
        if let Some(call) = self.launch_named(session) {
            if let Some(child) = self.children.sessions.get_mut(session) {
                child.launch = Some(call.clone());
            }
            self.emit_tool(&call).await?;
            return Ok(call);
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
}
