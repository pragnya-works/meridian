use super::super::children::{Announced, Protocol};
use super::super::turn::TurnState;
use super::super::wire::permission_response;
use super::permissions::{Asking, grant_key};
use super::{Grok, REPLY_WAIT, SUBAGENT_WAKE, Spawned, is_wake};
use crate::ProviderError;
use crate::approvals::Approval;
use crate::event::ProviderEvent;
use crate::user_input::{InputAdmission, Reply, grok_plan_form, grok_question_form};
use meridian_core::domain::{
    ContextUsage, PermissionDecision, ProviderRequestKind, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, TurnItemId};
use meridian_core::user_input::QuestionForm;
use serde_json::Value;
use std::sync::Arc;

fn subagent_outcome(status: Option<&str>) -> TurnItemStatus {
    match status {
        Some("cancelled") => TurnItemStatus::Cancelled,
        Some("completed") => TurnItemStatus::Completed,
        _ => TurnItemStatus::Failed,
    }
}

impl TurnState {
    pub(crate) async fn emit_late_reply(&mut self, grok: &Grok) -> Result<(), ProviderError> {
        let Some(text) = grok.take_late() else {
            return Ok(());
        };
        self.emit(ProviderEvent::AssistantDelta {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            message_id: MessageId::new(),
            text,
            stream_timing: None,
        })
        .await
    }

    pub(crate) async fn on_grok_usage(
        &mut self,
        grok: &Grok,
        params: &Value,
    ) -> Result<(), ProviderError> {
        let Some(used) = params.pointer("/_meta/totalTokens").and_then(Value::as_u64) else {
            return Ok(());
        };
        let model = self.session.discovery().current_model();
        let usage = ContextUsage::new(used, grok.window(model.as_deref()));
        if self.usage.replace(usage) == Some(usage) {
            return Ok(());
        }
        self.emit(ProviderEvent::ContextUsage {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            usage,
        })
        .await
    }

    pub(crate) async fn on_grok_notification(
        &mut self,
        grok: &Grok,
        params: &Value,
    ) -> Result<(), ProviderError> {
        let Some(session) = params["sessionId"].as_str() else {
            return Ok(());
        };
        let own = session == self.session.session_id;
        if !own && !self.children.knows(session) {
            return Ok(());
        }
        let update = &params["update"];
        match update["sessionUpdate"].as_str() {
            Some("subagent_spawned") => self.on_grok_spawned(grok, session, update).await,
            Some("subagent_finished") => self.on_grok_finished(update).await,
            Some("turn_completed") => {
                let wake = update["prompt_id"]
                    .as_str()
                    .is_some_and(|prompt| prompt.starts_with(SUBAGENT_WAKE));
                if own && wake {
                    self.replying = false;
                    self.children.wake.clear();
                }
                Ok(())
            }
            Some("retry_state") => self.on_grok_retry(update).await,
            _ => Ok(()),
        }
    }

    pub(crate) fn on_grok_queue(&mut self, params: &Value) {
        if params["sessionId"].as_str() == Some(&self.session.session_id) {
            self.replying = params["runningPromptId"].as_str().is_some_and(is_wake);
        }
    }

    async fn on_grok_spawned(
        &mut self,
        grok: &Grok,
        parent: &str,
        update: &Value,
    ) -> Result<(), ProviderError> {
        let Some(child) = update["child_session_id"].as_str() else {
            return Ok(());
        };
        let description = update["description"].as_str();
        let spawned = Spawned {
            id: update["subagent_id"].as_str().unwrap_or(child).to_owned(),
            address: update["agentAddress"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        };
        let call = self.grok_spawn_call(description, &spawned.id);
        grok.remember_spawned(child, spawned);
        let announced = self.children.announce(
            child,
            Announced {
                parent: parent.to_owned(),
                title: description.map(str::to_owned),
                cancellable: true,
                protocol: Protocol::Grok,
            },
        );
        if announced.launch.is_none() {
            announced.launch = call;
        }
        self.remember_child(child);
        self.child_launch(child).await?;
        self.child_started(child).await
    }

    fn grok_spawn_call(&self, description: Option<&str>, subagent: &str) -> Option<String> {
        let spawns = self.tools.iter().filter(|(call, tool)| {
            let name = tool
                .payload
                .get("_meta")
                .map(|meta| &meta["x.ai/tool"]["name"]);
            name.is_some_and(|name| name == "spawn_subagent")
                && tool
                    .payload
                    .get("rawInput")
                    .map(|input| input["description"].as_str())
                    == Some(description)
                && !self.children.was_launched_by(call)
        });
        let mut first = None;
        for (call, tool) in spawns {
            let output = tool.payload.get("rawOutput").map(Value::to_string);
            if output.is_some_and(|output| output.contains(subagent)) {
                return Some(call.clone());
            }
            first = first.or_else(|| Some(call.clone()));
        }
        first
    }

    async fn on_grok_finished(&mut self, update: &Value) -> Result<(), ProviderError> {
        let Some(child) = update["child_session_id"].as_str() else {
            return Ok(());
        };
        if !self.children.knows(child) {
            return Ok(());
        }
        if update["will_wake"] == true {
            self.children.wake.arm_after(REPLY_WAIT);
        }
        let ended = subagent_outcome(update["status"].as_str());
        self.child_stopped(child, ended).await
    }

    async fn on_grok_retry(&mut self, update: &Value) -> Result<(), ProviderError> {
        if update["type"] != "retrying" {
            return self.end_grok_retry().await;
        }
        let title = format!(
            "Grok is retrying ({} of {}): {}",
            update["attempt"],
            update["max_retries"],
            update["reason"].as_str().unwrap_or("no reason given"),
        );
        let item_id = self.retry.get_or_insert_with(TurnItemId::new).clone();
        self.emit(self.item(
            item_id,
            TurnItemKind::Notification,
            TurnItemStatus::Streaming,
            Some(title),
            None,
            None,
            false,
        ))
        .await
    }

    pub(crate) async fn end_grok_retry(&mut self) -> Result<(), ProviderError> {
        let Some(item_id) = self.retry.take() else {
            return Ok(());
        };
        self.emit(self.item(
            item_id,
            TurnItemKind::Notification,
            TurnItemStatus::Completed,
            None,
            None,
            None,
            false,
        ))
        .await
    }

    pub(crate) async fn on_grok_question(
        &mut self,
        id: Value,
        params: Value,
    ) -> Result<(), ProviderError> {
        let (form, fallback) = grok_question_form(&params);
        self.open_grok_card(id, &params, form, fallback).await
    }

    pub(crate) async fn on_grok_plan(
        &mut self,
        id: Value,
        params: Value,
    ) -> Result<(), ProviderError> {
        if let Some(plan) = params["planContent"].as_str() {
            self.emit(self.item(
                TurnItemId::new(),
                TurnItemKind::ProposedPlan,
                TurnItemStatus::Completed,
                Some("Plan".to_owned()),
                Some(plan.to_owned()),
                None,
                false,
            ))
            .await?;
        }
        self.open_grok_card(id, &params, Some(grok_plan_form()), Reply::GrokPlan)
            .await
    }

    async fn open_grok_card(
        &mut self,
        id: Value,
        params: &Value,
        form: Option<(QuestionForm, Reply)>,
        fallback: Reply,
    ) -> Result<(), ProviderError> {
        let parent_item_id = self.begin_request(params).await?;
        let admission = self
            .input
            .open(
                &self.session.client,
                id,
                parent_item_id,
                form,
                fallback,
                None,
            )
            .await?;
        if matches!(admission, InputAdmission::Ignored) {
            return Ok(());
        }
        if let Some(tool_id) = params["toolCallId"].as_str() {
            self.question_tools.insert(tool_id.to_owned());
            self.tools.remove(tool_id);
        }
        if matches!(admission, InputAdmission::Unavailable) {
            return self
                .emit(self.item(
                    TurnItemId::new(),
                    TurnItemKind::Error,
                    TurnItemStatus::Failed,
                    Some("Agent question not shown".into()),
                    Some("Meridian couldn't display this request. Ask Grok to ask in chat instead.".into()),
                    None,
                    false,
                ))
                .await;
        }
        Ok(())
    }

    pub(crate) async fn on_grok_permission(
        &mut self,
        grok: Arc<Grok>,
        id: Value,
        parent_item_id: Option<TurnItemId>,
        kind: ProviderRequestKind,
        params: Value,
    ) -> Result<(), ProviderError> {
        let parent_item_id = parent_item_id.or_else(|| {
            let call = params["toolCall"]["toolCallId"].as_str()?;
            self.tools.get(call)?.parent.clone()
        });
        let approved = grok
            .approves(Asking {
                mode: &self.runtime_mode,
                planning: self.planning,
                kind: &kind,
                params: &params,
                workspace: &self.workspace_root,
            })
            .await;
        if approved {
            let response = permission_response(&PermissionDecision::Accept, &params);
            return self
                .session
                .client
                .respond(id, response)
                .await
                .map_err(|error| self.session.failure("failed to answer permission", error));
        }
        let prompt = params["toolCall"]["title"]
            .as_str()
            .unwrap_or("Grok requested permission")
            .to_owned();
        let approval = Approval {
            parent_item_id,
            kind: kind.clone(),
            prompt,
            payload: params.clone(),
        };
        self.approvals
            .ask(&self.session.client, id, approval, move |decision| {
                let session_only = (*decision == PermissionDecision::AcceptForSession)
                    .then(|| grant_key(&kind, &params))
                    .flatten();
                match session_only {
                    Some(key) => {
                        grok.grant(key);
                        permission_response(&PermissionDecision::Accept, &params)
                    }
                    None => permission_response(decision, &params),
                }
            })
            .await
    }
}
