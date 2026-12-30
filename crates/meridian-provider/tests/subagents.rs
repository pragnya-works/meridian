#[path = "subagents/children.rs"]
mod children;
#[path = "subagents/claude.rs"]
mod claude;
#[path = "subagents/codex.rs"]
mod codex;
#[path = "subagents/control.rs"]
mod control;
#[path = "subagents/opencode.rs"]
mod opencode;
#[path = "subagents/report.rs"]
mod report;

use async_trait::async_trait;
use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, PermissionDecision, Run,
    RunStatus, RuntimeMode, Thread,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::codex::{CodexConfig, CodexProvider};
use meridian_provider::{
    PermissionHandler, PermissionRequest, ProviderDriver, ProviderError, ProviderEvent,
    ProviderTurnRequest,
};
use report::Report;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

const DEADLINE: Duration = Duration::from_secs(60);

#[derive(Debug)]
struct Decision(Option<PermissionDecision>);

#[async_trait]
impl PermissionHandler for Decision {
    async fn request_permission(
        &self,
        _request: PermissionRequest,
    ) -> Result<PermissionDecision, ProviderError> {
        match &self.0 {
            Some(decision) => Ok(decision.clone()),
            None => std::future::pending().await,
        }
    }
}

fn codex() -> Arc<dyn ProviderDriver> {
    Arc::new(CodexProvider::new(CodexConfig {
        instance_id: "mock".into(),
        display_name: "Codex mock".into(),
        program: env!("CARGO_BIN_EXE_codex_mock_server").into(),
        args: vec![],
        env: vec![],
    }))
}

fn claude() -> Arc<dyn ProviderDriver> {
    Arc::new(AcpProvider::new(AcpProviderConfig {
        instance_id: "mock".into(),
        display_name: "ACP mock".into(),
        program: env!("CARGO_BIN_EXE_acp_mock_agent").into(),
        args: vec![],
        env: vec![],
        mcp_servers: json!([]),
    }))
}

struct Session {
    provider: Arc<dyn ProviderDriver>,
    thread_id: ThreadId,
    mode: RuntimeMode,
    decision: Option<PermissionDecision>,
}

impl Session {
    fn new(provider: Arc<dyn ProviderDriver>) -> Self {
        Self {
            provider,
            thread_id: ThreadId::new(),
            mode: RuntimeMode::ApprovalRequired,
            decision: Some(PermissionDecision::Accept),
        }
    }

    fn request(&self, text: String) -> ProviderTurnRequest {
        let now = Utc::now();
        let run_id = RunId::new();
        let message_id = MessageId::new();
        ProviderTurnRequest {
            thread: Thread {
                id: self.thread_id.clone(),
                project_id: ProjectId::new(),
                title: "Sub-agents".into(),
                title_state: Default::default(),
                model_selection: ModelSelection {
                    provider_instance_id: "mock".into(),
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: self.mode.clone(),
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                created_at: now,
                updated_at: now,
                archived_at: None,
                queue_paused: false,
                settled_at: None,
                context_usage: None,
                last_provider_instance_id: None,
                agent_session: None,
                forked_from: None,
                rewind: None,
            },
            run: Run {
                id: run_id.clone(),
                thread_id: self.thread_id.clone(),
                ordinal: 1,
                status: RunStatus::Queued,
                trigger_message_id: Some(message_id.clone()),
                root_node_id: None,
                created_at: now,
                started_at: None,
                completed_at: None,
                error: None,
                metadata: Default::default(),
            },
            prompt: Message {
                id: message_id,
                thread_id: self.thread_id.clone(),
                run_id: Some(run_id),
                role: MessageRole::User,
                text,
                attachments: vec![],
                status: MessageStatus::Completed,
                created_at: now,
                updated_at: now,
            },
            attachments: vec![],
            workspace_root: std::env::temp_dir().display().to_string(),
            permission_handler: Arc::new(Decision(self.decision.clone())),
            conversation: Default::default(),
            tool_servers: Vec::new(),
        }
    }

    async fn play_with(
        &self,
        script: Value,
        mut on_event: impl FnMut(&ProviderEvent, &RunId),
    ) -> Report {
        let request = self.request(format!("script:{script}"));
        let run_id = request.run.id.clone();
        let (events, mut rx) = mpsc::channel(512);
        let provider = self.provider.clone();
        let turn = tokio::spawn(async move { provider.start_turn(request, events).await });
        let mut report = Report::default();
        timeout(DEADLINE, async {
            while let Some(event) = rx.recv().await {
                on_event(&event, &run_id);
                report.record(event);
            }
        })
        .await
        .expect("the turn timed out");
        turn.await.unwrap().expect("the turn failed");
        report
    }

    async fn play(&self, script: Value) -> Report {
        self.play_with(script, |_, _| {}).await
    }

    async fn stop(&self, script: Value, when: impl Fn(&ProviderEvent) -> bool) -> Report {
        let mut stopped = false;
        self.play_with(script, |event, run_id| {
            if !stopped && when(event) {
                stopped = true;
                let (provider, thread_id, run_id) = (
                    self.provider.clone(),
                    self.thread_id.clone(),
                    run_id.clone(),
                );
                tokio::spawn(async move { provider.interrupt_turn(thread_id, run_id).await });
            }
        })
        .await
    }
}

mod acp {
    use super::*;

    pub fn update(launch: Option<&str>, mut update: Value) -> Value {
        if let Some(launch) = launch {
            update["_meta"] = json!({"claudeCode": {"parentToolUseId": launch}});
        }
        json!({"jsonrpc": "2.0", "method": "session/update",
               "params": {"sessionId": "$SESSION", "update": update}})
    }

    pub fn says(launch: Option<&str>, text: &str) -> Value {
        update(
            launch,
            json!({"sessionUpdate": "agent_message_chunk",
                              "content": {"type": "text", "text": text}}),
        )
    }

    pub fn thinks(launch: Option<&str>, text: &str) -> Value {
        update(
            launch,
            json!({"sessionUpdate": "agent_thought_chunk",
                              "content": {"type": "text", "text": text}}),
        )
    }

    pub fn calls(launch: Option<&str>, id: &str, title: &str) -> Value {
        update(
            launch,
            json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": title,
                              "kind": "other", "status": "in_progress"}),
        )
    }

    pub fn call_ends(id: &str) -> Value {
        update(
            None,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id,
                            "status": "completed"}),
        )
    }

    pub fn asks(launch: Option<&str>, id: &str, kind: &str) -> Value {
        let mut call = json!({"toolCallId": id, "title": format!("Do {id}"), "kind": kind});
        if let Some(launch) = launch {
            call["_meta"] = json!({"claudeCode": {"parentToolUseId": launch}});
        }
        json!({"jsonrpc": "2.0", "id": 77, "method": "session/request_permission", "params": {
            "sessionId": "$SESSION", "toolCall": call,
            "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "no", "name": "Reject", "kind": "reject_once"}]}})
    }

    pub fn ends(reason: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": "$PROMPT", "result": {"stopReason": reason}})
    }
}

mod cx {
    use super::*;

    pub fn notify(thread: &str, turn: &str, method: &str, extra: Value) -> Value {
        let mut params = json!({"threadId": thread, "turnId": turn});
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({"method": method, "params": params})
    }

    pub fn started(thread: &str, turn: &str) -> Value {
        json!({"method": "turn/started", "params": {"threadId": thread, "turn": {
            "id": turn, "status": "inProgress", "items": []}}})
    }

    pub fn ended(thread: &str, turn: &str, status: &str) -> Value {
        json!({"method": "turn/completed", "params": {"threadId": thread, "turn": {
            "id": turn, "status": status, "error": null, "items": []}}})
    }

    pub fn item(thread: &str, turn: &str, done: bool, item: Value) -> Value {
        let method = if done {
            "item/completed"
        } else {
            "item/started"
        };
        notify(thread, turn, method, json!({ "item": item }))
    }

    pub fn said(thread: &str, turn: &str, id: &str, text: &str) -> Value {
        item(
            thread,
            turn,
            true,
            json!({"type": "agentMessage", "id": id, "text": text}),
        )
    }

    pub fn activity(thread: &str, turn: &str, id: &str, kind: &str, other: &str) -> Value {
        item(
            thread,
            turn,
            true,
            json!({"type": "subAgentActivity", "id": id, "kind": kind,
            "agentThreadId": other, "agentPath": format!("/root/{other}")}),
        )
    }

    pub fn spawned(thread: &str, turn: &str, child: &str, name: &str) -> Value {
        item(
            thread,
            turn,
            true,
            json!({"type": "subAgentActivity", "id": format!("spawn-{child}"),
            "kind": "started", "agentThreadId": child, "agentPath": format!("/root/{name}")}),
        )
    }

    pub fn collab(done: bool, id: &str, tool: &str, receivers: &[&str]) -> Value {
        let status = if done { "completed" } else { "inProgress" };
        item(
            "$ROOT",
            "$TURN",
            done,
            json!({"type": "collabAgentToolCall", "id": id, "tool": tool,
            "status": status, "senderThreadId": "$ROOT", "receiverThreadIds": receivers,
            "prompt": "Read package.json", "agentsStates": {}}),
        )
    }

    pub fn command(thread: &str, turn: &str, id: &str, status: &str) -> Value {
        item(
            thread,
            turn,
            status != "inProgress",
            json!({"type": "commandExecution", "id": id,
            "command": format!("run {id}"), "cwd": "/work", "status": status,
            "commandActions": [], "aggregatedOutput": null}),
        )
    }

    pub fn asks(thread: &str, turn: &str, item: &str) -> Value {
        let mut request = notify(
            thread,
            turn,
            "item/commandExecution/requestApproval",
            json!({"itemId": item, "command": format!("run {item}")}),
        );
        request["id"] = json!(40);
        request
    }

    pub fn usage(thread: &str, turn: &str) -> Value {
        notify(
            thread,
            turn,
            "thread/tokenUsage/updated",
            json!({"tokenUsage": {
            "last": {"totalTokens": 10}, "total": {"totalTokens": 10}, "modelContextWindow": 100}}),
        )
    }
}
