#[cfg(test)]
mod tests;

use super::children::{Announced, Protocol};
use super::tool_calls::ToolCall;
use super::turn::TurnState;
use super::{STEER_METHOD, STEER_TIMEOUT};
use crate::ProviderError;
use meridian_acp::{AcpClient, AcpError};
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

pub(super) const CAPABILITY: &str = "opencode/child-session-updates";
pub(super) const UPDATE_METHOD: &str = "opencode/session/child_update";

const PROBE_GAP: Duration = Duration::from_millis(250);
const IDLE_PROBES: u8 = 2;

#[derive(Default)]
pub(super) struct Wake {
    due: Option<Instant>,
    gap: Option<Duration>,
    idle: u8,
}

impl Wake {
    pub(super) fn arm(&mut self) {
        self.due = Some(Instant::now() + self.gap.unwrap_or(PROBE_GAP));
        self.idle = 0;
    }

    pub(super) fn arm_after(&mut self, gap: Duration) {
        self.gap = Some(gap);
        self.arm();
    }

    pub(super) fn clear(&mut self) {
        self.due = None;
    }

    pub(super) fn heard(&mut self) {
        if self.pending() {
            self.arm();
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.due.is_some()
    }

    pub(super) fn due(&self) -> Option<Instant> {
        self.due
    }

    fn answered(&mut self, busy: bool) {
        self.idle = if busy { 0 } else { self.idle + 1 };
        self.due = (self.idle < IDLE_PROBES).then(|| Instant::now() + PROBE_GAP);
    }
}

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

fn session_launched_by(launch: &ToolCall) -> Option<&str> {
    launch
        .payload
        .get("rawOutput")?
        .pointer("/metadata/sessionID")?
        .as_str()
}

impl TurnState {
    pub(super) fn follow_message(&mut self, update: &Value) {
        let source = update["messageId"].as_str();
        if self.session.opencode && source != self.message_source.as_deref() {
            self.message = None;
            self.message_source = source.map(str::to_owned);
        }
    }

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
        if let Some(call) = self.launch_that_returned(session) {
            self.link_child(&call).await?;
        }
        match params["type"].as_str() {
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
        let awaits = self.unlinked_launches(session).next().is_some()
            && self
                .children
                .sessions
                .get(session)
                .is_some_and(|child| child.launch.is_none());
        let Some(child) = self.children.sessions.get_mut(session) else {
            return Ok(());
        };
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

    fn launch_that_returned(&self, session: &str) -> Option<String> {
        self.children
            .sessions
            .get(session)
            .filter(|child| child.launch.is_none())?;
        self.tools
            .iter()
            .find(|(_, tool)| session_launched_by(tool) == Some(session))
            .map(|(call, _)| call.clone())
    }

    pub(super) async fn link_child(&mut self, call: &str) -> Result<(), ProviderError> {
        let Some(session) = self
            .tools
            .get(call)
            .and_then(session_launched_by)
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

    pub(super) async fn release_held(&mut self, session: &str) -> Result<(), ProviderError> {
        let Some(child) = self.children.sessions.get_mut(session) else {
            return Ok(());
        };
        for update in std::mem::take(&mut child.held) {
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

    pub(super) async fn probe_wake(&mut self) {
        if self.session.grok.is_some() {
            match self.replying {
                true => self.children.wake.arm(),
                false => self.children.wake.clear(),
            }
            return;
        }
        let busy = is_running(&self.session.client, &self.session.session_id).await;
        if busy
            && *self.cancel.borrow()
            && let Err(error) = self.interrupt_wake().await
        {
            tracing::warn!(%error, "could not interrupt OpenCode after a stop");
        }
        self.children.wake.answered(busy);
    }

    async fn interrupt_wake(&mut self) -> Result<(), ProviderError> {
        let session = &self.session;
        self.close_session(&session.session_id).await?;
        self.resume_session(&session.session_id).await
    }
}
