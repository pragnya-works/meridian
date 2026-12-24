//! OpenCode's sub-agents. It runs each as a session below the one that
//! launched it, and a client that asks for them hears
//! `opencode/session/child_update`: a status, or a `session/update` of the
//! child. Its sub-agents run in the background, so it answers the prompt while
//! they work, wakes the parent with each one's report, and says nothing when
//! the parent is done with them.

use super::children::{Announced, Protocol};
use super::tool_calls::ToolCall;
use super::{STEER_METHOD, STEER_TIMEOUT, TurnState};
use crate::ProviderError;
use meridian_acp::{AcpClient, AcpError};
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

/// What a client says to be sent child sessions.
pub(super) const CAPABILITY: &str = "opencode/child-session-updates";
pub(super) const UPDATE_METHOD: &str = "opencode/session/child_update";

/// How long the parent is left before it is asked again whether it works.
const PROBE_GAP: Duration = Duration::from_millis(250);
/// How often in a row it has to be idle. Once could fall between a
/// sub-agent's end and the parent's waking to it.
const IDLE_PROBES: u8 = 2;

/// Whether the parent may still work on what a finished sub-agent reported.
#[derive(Default)]
pub(super) struct Wake {
    due: Option<Instant>,
    idle: u8,
}

impl Wake {
    /// A sub-agent ended, so the parent is about to hear of it.
    pub(super) fn arm(&mut self) {
        self.due = Some(Instant::now() + PROBE_GAP);
        self.idle = 0;
    }

    /// The parent said or did something, so it was not done.
    pub(super) fn heard(&mut self) {
        if self.pending() {
            self.arm();
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.due.is_some()
    }

    /// When to ask next.
    pub(super) fn due(&self) -> Option<Instant> {
        self.due
    }

    fn answered(&mut self, busy: bool) {
        self.idle = if busy { 0 } else { self.idle + 1 };
        self.due = (self.idle < IDLE_PROBES).then(|| Instant::now() + PROBE_GAP);
    }
}

/// Whether `session` is running. OpenCode's steering answers `promptRequired`
/// for a session that is not. To one that is, a prompt it cannot read is an
/// invalid request, which leaves the session as it was: an image with neither
/// data nor an address is such a prompt.
async fn is_running(client: &AcpClient, session: &str) -> bool {
    let params = json!({
        "sessionId": session,
        "prompt": [{ "type": "image", "mimeType": "image/png", "data": "" }],
        "_meta": { "steering": { "idleBehavior": "promptRequired" } },
    });
    matches!(
        tokio::time::timeout(STEER_TIMEOUT, client.request(STEER_METHOD, params)).await,
        Ok(Err(AcpError::JsonRpc(-32602, _)))
    )
}

impl TurnState {
    /// Starts a new reply where OpenCode's own message id changes. A
    /// sub-agent can end while the parent is mid-sentence, so its end says
    /// nothing about where one reply stops and the next begins.
    pub(super) fn follow_message(&mut self, update: &Value) {
        let source = update["messageId"].as_str();
        if self.session.opencode && source != self.message_source.as_deref() {
            self.message = None;
            self.message_source = source.map(str::to_owned);
        }
    }

    /// Takes a `child_update` of one of this session's sub-agents.
    pub(super) async fn on_opencode_child(&mut self, params: &Value) -> Result<(), ProviderError> {
        if params["rootSessionId"].as_str() != Some(&self.session.session_id) {
            return Ok(());
        }
        let (Some(session), Some(parent)) = (
            params["childSessionId"].as_str(),
            params["parentSessionId"].as_str(),
        ) else {
            return Ok(());
        };
        let protocol = Protocol::OpenCode {
            steers: self.session.native_steering,
        };
        let child = self.children.announce(
            session,
            Announced {
                parent: parent.to_owned(),
                title: None,
                cancellable: true,
                protocol,
            },
        );
        if let Some(title) = params["title"].as_str() {
            child.announced.title = Some(title.to_owned());
        }
        self.remember_child(session);
        match params["type"].as_str() {
            // A sub-agent that was created is about to run.
            Some("status") => match params["status"].as_str() {
                Some("created" | "running") => self.child_started(session).await,
                Some("completed") => self.child_stopped(session, TurnItemStatus::Completed).await,
                Some("interrupted") => self.child_stopped(session, TurnItemStatus::Cancelled).await,
                Some("failed") => {
                    self.show_failure(session, params["error"]["message"].as_str())
                        .await?;
                    self.child_stopped(session, TurnItemStatus::Failed).await
                }
                _ => Ok(()),
            },
            Some("update") => self.on_opencode_update(session, &params["update"]).await,
            _ => Ok(()),
        }
    }

    async fn on_opencode_update(
        &mut self,
        session: &str,
        update: &Value,
    ) -> Result<(), ProviderError> {
        let mut update = update.clone();
        // What a sub-agent does is shown below the call that launched it.
        let awaits = self.unlinked_launches(session).next().is_some()
            && self
                .children
                .sessions
                .get(session)
                .is_some_and(|child| child.launch.is_none());
        let Some(child) = self.children.sessions.get_mut(session) else {
            return Ok(());
        };
        // OpenCode names the sub-agent in front of each of its calls.
        if let Some(title) = &child.announced.title
            && let Some(own) = update["title"]
                .as_str()
                .and_then(|named| named.strip_prefix(title.as_str())?.strip_prefix(": "))
        {
            update["title"] = json!(own);
        }
        if awaits {
            child.held.push(update);
            return Ok(());
        }
        self.on_child_update(session, &update).await
    }

    /// The session that asks. OpenCode asks for its sub-agents on the
    /// parent's session, and names the one that asks in a permission's
    /// metadata, and at the head of the id of the call that asks.
    pub(super) fn asking_session<'a>(&self, request: &'a Value) -> &'a str {
        let call = request["toolCall"]["toolCallId"]
            .as_str()
            .or_else(|| request["toolCallId"].as_str());
        let named = request
            .pointer("/toolCall/_meta/opencode~1child-session/id")
            .and_then(Value::as_str)
            .or_else(|| call?.split_once(':').map(|(session, _)| session));
        named
            .filter(|session| self.children.is_opencode(session))
            .or_else(|| request["sessionId"].as_str())
            .unwrap_or_default()
    }

    /// The calls of `session`'s parent that launch a sub-agent and have yet
    /// to say which.
    fn unlinked_launches<'a>(
        &'a self,
        session: &str,
    ) -> impl Iterator<Item = (&'a String, &'a ToolCall)> {
        let parent = self
            .children
            .sessions
            .get(session)
            .and_then(|child| self.children.sessions.get(&child.announced.parent))
            .and_then(|parent| parent.launch.as_ref())
            .and_then(|launch| self.tools.get(launch))
            .map(|tool| tool.item_id.clone());
        self.tools.iter().filter(move |(call, tool)| {
            tool.parent == parent
                && tool.payload.get("name") == Some(&json!("subagent"))
                && !self.children.was_launched_by(call)
                && self.tool_status(call).is_open()
        })
    }

    /// The one call that launches a sub-agent under `session`'s name, for one
    /// that must be shown before the call has returned.
    pub(super) fn launch_named(&self, session: &str) -> Option<String> {
        let title = self
            .children
            .sessions
            .get(session)?
            .announced
            .title
            .as_ref()?;
        let mut named = self.unlinked_launches(session).filter(|(_, tool)| {
            let input = tool.payload.get("rawInput");
            input.is_some_and(|input| input["description"] == title.as_str())
        });
        let (call, _) = named.next()?;
        named.next().is_none().then(|| call.clone())
    }

    /// Ties a sub-agent to the call that launched it, which OpenCode says in
    /// the result of that call.
    pub(super) async fn link_child(&mut self, call: &str) -> Result<(), ProviderError> {
        let Some(session) = self
            .tools
            .get(call)
            .and_then(|tool| {
                tool.payload
                    .get("rawOutput")?
                    .pointer("/metadata/sessionID")
            })
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Ok(());
        };
        match self.children.sessions.get_mut(&session) {
            Some(child)
                if child.launch.is_none()
                    && matches!(child.announced.protocol, Protocol::OpenCode { .. }) =>
            {
                child.launch = Some(call.to_owned());
            }
            _ => return Ok(()),
        }
        self.release_held(&session).await?;
        self.emit_above(&session).await
    }

    /// Records what a sub-agent did before its launch was known.
    pub(super) async fn release_held(&mut self, session: &str) -> Result<(), ProviderError> {
        let Some(child) = self.children.sessions.get_mut(session) else {
            return Ok(());
        };
        for update in std::mem::take(&mut child.held) {
            // Recording a call can link another sub-agent, which comes here.
            Box::pin(self.on_child_update(session, &update)).await?;
        }
        Ok(())
    }

    async fn show_failure(
        &mut self,
        session: &str,
        error: Option<&str>,
    ) -> Result<(), ProviderError> {
        let launch = self.child_launch(session).await?;
        let parent = self.launch_item(&launch).await?;
        let event = self.item(
            TurnItemId::new(),
            TurnItemKind::Error,
            TurnItemStatus::Failed,
            Some("Sub-agent failed".to_owned()),
            Some(error.unwrap_or("OpenCode gave no reason.").to_owned()),
            None,
            false,
        );
        self.emit(event.launched_by(Some(parent))).await
    }

    /// Asks whether the parent still works on a sub-agent's report. After the
    /// user stopped the turn it may not, so it is interrupted.
    pub(super) async fn probe_wake(&mut self) {
        let busy = is_running(&self.session.client, &self.session.session_id).await;
        if busy
            && *self.cancel.borrow()
            && let Err(error) = self.interrupt_wake().await
        {
            tracing::warn!(%error, "could not interrupt OpenCode after a stop");
        }
        self.children.wake.answered(busy);
    }

    /// Closing a session interrupts it, whoever woke it; resuming it takes the
    /// next prompt as before.
    async fn interrupt_wake(&mut self) -> Result<(), ProviderError> {
        let session = &self.session;
        self.close_session(&session.session_id).await?;
        self.resume_session(&session.session_id).await
    }
}
