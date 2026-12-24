//! What sub-agents do is reported under the tool call that launched them, and
//! what they ask reaches the user. The message sequences follow recorded
//! Codex 0.156 sessions and the Claude Code ACP adapter.

use async_trait::async_trait;
use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, PermissionDecision,
    ProviderRequestKind, Run, RunStatus, RuntimeMode, Thread, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::codex::{CodexConfig, CodexProvider};
use meridian_provider::{
    PermissionHandler, PermissionRequest, ProviderDriver, ProviderError, ProviderEvent,
    ProviderTurnRequest, SteerDelivery,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

#[path = "subagents/children.rs"]
mod children;
#[path = "subagents/control.rs"]
mod control;
#[path = "subagents/opencode.rs"]
mod opencode;

const DEADLINE: Duration = Duration::from_secs(20);

/// Answers every approval the same way, or never.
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

/// One conversation with a mock agent that plays scripts.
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

    /// Starts a turn that plays `script` and calls `on_event` as it reports.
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

    /// Plays `script` and stops the turn at the first event `when` picks.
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

struct Item {
    id: TurnItemId,
    parent: Option<TurnItemId>,
    kind: TurnItemKind,
    status: TurnItemStatus,
    title: Option<String>,
    text: String,
}

/// What a turn reported, folded the way the thread's record folds it.
#[derive(Default)]
struct Report {
    items: Vec<Item>,
    replies: Vec<(MessageId, String)>,
    asked: Vec<(Option<TurnItemId>, ProviderRequestKind, String)>,
    /// How many approvals the agent took back.
    withdrawn: usize,
    usage_reports: usize,
    outcome: Option<TerminalRunStatus>,
}

impl Report {
    fn record(&mut self, event: ProviderEvent) {
        assert_eq!(
            self.outcome, None,
            "reported after the turn finished: {event:?}"
        );
        match event {
            ProviderEvent::AssistantDelta {
                message_id, text, ..
            } => match self.replies.iter_mut().find(|reply| reply.0 == message_id) {
                Some(reply) => reply.1.push_str(&text),
                None => self.replies.push((message_id, text)),
            },
            ProviderEvent::TurnItemUpdate {
                item_id,
                parent_item_id,
                kind,
                status,
                title,
                text,
                append_text,
                ..
            } => {
                let index = self.items.iter().position(|item| item.id == item_id);
                let index = index.unwrap_or_else(|| {
                    if let Some(parent) = &parent_item_id {
                        let launch = self.items.iter().find(|item| item.id == *parent);
                        let launch = launch.expect("a launch is reported before its work");
                        assert_eq!(launch.kind, TurnItemKind::ToolCall);
                    }
                    self.items.push(Item {
                        id: item_id,
                        parent: parent_item_id,
                        kind,
                        status: status.clone(),
                        title: None,
                        text: String::new(),
                    });
                    self.items.len() - 1
                });
                let item = &mut self.items[index];
                item.status = status;
                item.title = title.or(item.title.take());
                if let Some(text) = text {
                    if !append_text {
                        item.text.clear();
                    }
                    item.text.push_str(&text);
                }
            }
            ProviderEvent::PermissionRequested {
                parent_item_id,
                kind,
                prompt,
                ..
            } => {
                self.asked.push((parent_item_id, kind, prompt));
            }
            ProviderEvent::PermissionWithdrawn { .. } => self.withdrawn += 1,
            ProviderEvent::ContextUsage { .. } => self.usage_reports += 1,
            ProviderEvent::TurnFinished { status, .. } => self.outcome = Some(status),
            _ => {}
        }
    }

    /// The items as an indented outline, sub-agents below their launch.
    fn outline(&self) -> Vec<String> {
        let mut below: HashMap<Option<&TurnItemId>, Vec<&Item>> = HashMap::new();
        for item in &self.items {
            below.entry(item.parent.as_ref()).or_default().push(item);
        }
        fn walk(
            below: &HashMap<Option<&TurnItemId>, Vec<&Item>>,
            parent: Option<&TurnItemId>,
            depth: usize,
            lines: &mut Vec<String>,
        ) {
            for item in below.get(&parent).into_iter().flatten() {
                let what = match item.kind {
                    TurnItemKind::ToolCall => format!("tool {}", item.title.as_deref().unwrap()),
                    TurnItemKind::AssistantMessage => format!("said {}", item.text),
                    TurnItemKind::Reasoning => format!("thought {}", item.text),
                    TurnItemKind::Plan => format!("plan {}", item.text),
                    TurnItemKind::Error => format!("error {}", item.text),
                    _ => format!("{:?} {}", item.kind, item.text),
                };
                let status = format!("{:?}", item.status).to_lowercase();
                lines.push(format!("{}{what} ({status})", "  ".repeat(depth)));
                walk(below, Some(&item.id), depth + 1, lines);
            }
        }
        let mut lines = vec![];
        walk(&below, None, 0, &mut lines);
        lines
    }

    fn said(&self) -> Vec<&str> {
        self.replies.iter().map(|reply| reply.1.as_str()).collect()
    }

    /// The title of the launch each request was shown under.
    fn askers(&self) -> Vec<Option<&str>> {
        self.asked
            .iter()
            .map(|(parent, ..)| {
                let parent = parent.as_ref()?;
                self.items
                    .iter()
                    .find(|item| item.id == *parent)?
                    .title
                    .as_deref()
            })
            .collect()
    }
}

/// Claude Code's updates, sent on behalf of the sub-agent behind `launch`.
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

#[tokio::test]
async fn claude_sub_agents_that_run_at_once_stay_apart() {
    let (one, two) = (Some("a1"), Some("a2"));
    let report = Session::new(claude())
        .play(json!([
            acp::says(None, "I will "),
            acp::calls(None, "a1", "Explore the lexer"),
            acp::calls(None, "a2", "Explore the parser"),
            acp::thinks(None, "Waiting"),
            acp::thinks(one, "Where "),
            acp::says(two, "The parser "),
            acp::thinks(one, "is it?"),
            acp::calls(one, "c1", "Read lexer.rs"),
            acp::says(two, "is small."),
            acp::thinks(None, " for them"),
            // Claude Code leaves the tag out of some later updates.
            acp::call_ends("c1"),
            acp::says(one, "Found it."),
            acp::update(
                one,
                json!({"sessionUpdate": "plan", "entries": [
                {"content": "Read", "status": "completed"}]})
            ),
            acp::call_ends("a1"),
            acp::call_ends("a2"),
            acp::says(None, "Both are done."),
            acp::ends("end_turn"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool Explore the lexer (completed)",
            "  thought Where is it? (completed)",
            "  tool Read lexer.rs (completed)",
            "  said Found it. (completed)",
            "  plan [x] Read (streaming)",
            "tool Explore the parser (completed)",
            "  said The parser is small. (completed)",
            "thought Waiting for them (completed)",
        ]
    );
    assert_eq!(report.said(), ["I will ", "Both are done."]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn a_claude_sub_agent_does_not_cut_the_reply_in_two() {
    let report = Session::new(claude())
        .play(json!([
            acp::calls(None, "a1", "Run in the background"),
            acp::call_ends("a1"),
            acp::says(None, "While that "),
            acp::says(Some("a1"), "Working."),
            acp::calls(Some("a1"), "c1", "List files"),
            acp::says(None, "runs, hello."),
            acp::ends("end_turn"),
        ]))
        .await;
    assert_eq!(report.said(), ["While that runs, hello."]);
    assert_eq!(
        report.outline(),
        [
            "tool Run in the background (completed)",
            "  said Working. (completed)",
            "  tool List files (streaming)",
        ]
    );
}

#[tokio::test]
async fn claude_sub_agents_nest_and_unknown_launches_get_a_row() {
    let report = Session::new(claude())
        .play(json!([
            acp::calls(None, "a1", "Outer"),
            acp::calls(Some("a1"), "a2", "Inner"),
            acp::says(Some("a2"), "Deep."),
            // Launched by an earlier turn, so never announced in this one.
            acp::says(Some("gone"), "Still here."),
            acp::calls(Some("gone"), "c1", "Read notes"),
            // Announced after its sub-agent already reported.
            acp::says(Some("late"), "Early."),
            acp::calls(None, "late", "Late launch"),
            acp::call_ends("late"),
            acp::ends("end_turn"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool Outer (streaming)",
            "  tool Inner (streaming)",
            "    said Deep. (streaming)",
            "tool Sub-agent (streaming)",
            "  said Still here. (completed)",
            "  tool Read notes (streaming)",
            "tool Late launch (completed)",
            "  said Early. (completed)",
        ]
    );
    assert!(report.said().is_empty());
}

#[tokio::test]
async fn a_tag_that_names_no_launch_leaves_work_with_the_agent() {
    let tagged = |tag: Value| {
        let mut call = acp::calls(None, "c", "Odd tag");
        call["params"]["update"]["_meta"] = json!({"claudeCode": {"parentToolUseId": tag}});
        call
    };
    for tag in [
        json!(""),
        json!(null),
        json!(7),
        json!({"id": "a"}),
        json!("c"),
    ] {
        let script = json!([tagged(tag), acp::says(None, "Hi"), acp::ends("end_turn")]);
        let report = Session::new(claude()).play(script).await;
        assert_eq!(report.outline(), ["tool Odd tag (streaming)"]);
        assert_eq!(report.said(), ["Hi"]);
    }
    // Two calls that claim to have launched each other still form a tree.
    let report = Session::new(claude())
        .play(json!([
            acp::calls(Some("b"), "a", "A"),
            acp::calls(Some("a"), "b", "B"),
            acp::ends("end_turn"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        ["tool B (streaming)", "  tool A (streaming)"]
    );
}

#[tokio::test]
async fn a_claude_sub_agent_asks_under_its_launch_in_every_access_mode() {
    use ProviderRequestKind::{Command, FileChange};
    let ask = |kind| {
        json!([
            acp::thinks(None, "Hm"),
            acp::calls(None, "a1", "Fix the build"),
            acp::thinks(None, "Next"),
            acp::asks(Some("a1"), "make", kind),
            {"await": 1},
            acp::thinks(None, " up"),
            acp::says(None, "$RECEIVED"),
            acp::ends("end_turn"),
        ])
    };
    for (mode, kind, asked) in [
        (RuntimeMode::ApprovalRequired, "execute", Some(Command)),
        (RuntimeMode::AutoAcceptEdits, "execute", Some(Command)),
        (RuntimeMode::ApprovalRequired, "edit", Some(FileChange)),
        (RuntimeMode::AutoAcceptEdits, "edit", None),
        (RuntimeMode::Auto, "execute", None),
        (RuntimeMode::FullAccess, "execute", None),
    ] {
        let mut session = Session::new(claude());
        session.mode = mode;
        let report = session.play(ask(kind)).await;
        let kinds = report.asked.iter().map(|asked| asked.1.clone());
        assert_eq!(
            kinds.collect::<Vec<_>>(),
            asked.iter().cloned().collect::<Vec<_>>()
        );
        assert!(
            report
                .askers()
                .iter()
                .all(|asker| *asker == Some("Fix the build"))
        );
        assert!(report.said()[0].contains(r#""optionId":"yes""#));
        // The agent was not the one interrupted, so its thought goes on.
        assert_eq!(
            report.outline().last().unwrap(),
            "thought Next up (completed)"
        );
    }
    let mut session = Session::new(claude());
    session.decision = Some(PermissionDecision::Decline);
    let report = session.play(ask("execute")).await;
    assert!(report.said()[0].contains(r#""optionId":"no""#));
}

#[tokio::test]
async fn the_agents_own_request_names_no_sub_agent() {
    let report = Session::new(claude())
        .play(json!([
            acp::calls(None, "a1", "Explore"),
            acp::calls(None, "own", "Build"),
            // The call was announced as the agent's, whatever the request says.
            acp::asks(Some("a1"), "own", "execute"),
            {"await": 1},
            acp::ends("end_turn"),
        ]))
        .await;
    assert_eq!(report.askers(), [None]);
}

#[tokio::test]
async fn an_approval_left_open_when_the_turn_ends_is_cancelled() {
    for (provider, first, second) in [
        (
            claude(),
            json!([
                acp::calls(None, "a1", "Background"),
                acp::asks(Some("a1"), "make", "execute"),
                acp::ends("end_turn"),
            ]),
            json!([{"await": 1}, acp::says(None, "$RECEIVED"), acp::ends("end_turn")]),
        ),
        (
            codex(),
            json!([
                cx::spawned("$ROOT", "$TURN", "child", "helper"),
                cx::started("child", "ct"),
                cx::asks("child", "ct", "cmd"),
                cx::ended("child", "ct", "completed"),
                cx::ended("$ROOT", "$TURN", "completed"),
            ]),
            json!([{"await": 1}, cx::said("$ROOT", "$TURN", "m", "$RECEIVED"),
                   cx::ended("$ROOT", "$TURN", "completed")]),
        ),
    ] {
        let mut session = Session::new(provider);
        session.decision = None;
        let report = session.play(first).await;
        assert_eq!(report.asked.len(), 1);
        assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
        let answer = session.play(second).await.said().concat();
        assert!(answer.contains("cancel"), "{answer}");
    }
}

#[tokio::test]
async fn steering_closes_what_claude_sub_agents_had_open() {
    let session = Session::new(claude());
    let message = |text: &str| session.request(text.to_owned()).prompt;
    let steer = message(&format!(
        "script:{}",
        json!([
            // The cancelled sub-agent says one more thing.
            acp::says(Some("a1"), "Stopping."),
            acp::says(None, "Changed course."),
            acp::ends("end_turn"),
        ])
    ));
    let (sent, delivery) = tokio::sync::oneshot::channel();
    let mut sent = Some(sent);
    let script = json!([
        acp::calls(None, "a1", "Explore"),
        acp::calls(Some("a1"), "c1", "Read lexer.rs"),
        acp::says(Some("a1"), "Reading."),
        {"await": 1},
        acp::ends("cancelled"),
    ]);
    let report = session
        .play_with(script, |event, run_id| {
            let speaking = matches!(
                event,
                ProviderEvent::TurnItemUpdate {
                    kind: TurnItemKind::AssistantMessage,
                    ..
                }
            );
            if let Some(sent) = sent.take_if(|_| speaking) {
                let (provider, thread_id, run_id, steer) = (
                    session.provider.clone(),
                    session.thread_id.clone(),
                    run_id.clone(),
                    steer.clone(),
                );
                tokio::spawn(async move {
                    let _ = sent.send(provider.steer_turn(&thread_id, &run_id, &steer, &[]).await);
                });
            }
        })
        .await;
    assert_eq!(delivery.await.unwrap().unwrap(), SteerDelivery::Accepted);
    assert_eq!(
        report.outline(),
        [
            "tool Explore (cancelled)",
            "  tool Read lexer.rs (cancelled)",
            "  said Reading. (completed)",
            "tool Sub-agent (streaming)",
            "  said Stopping. (streaming)",
        ]
    );
    assert_eq!(report.said(), ["Changed course."]);
}

/// Codex app-server messages about a thread and one of its turns.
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

    /// How Codex's second multi-agent version reports a launch.
    pub fn spawned(thread: &str, turn: &str, child: &str, name: &str) -> Value {
        item(
            thread,
            turn,
            true,
            json!({"type": "subAgentActivity", "id": format!("spawn-{child}"),
            "kind": "started", "agentThreadId": child, "agentPath": format!("/root/{name}")}),
        )
    }

    /// How the first version reports a call to a multi-agent tool.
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

#[tokio::test]
async fn codex_sub_agents_that_run_at_once_stay_apart() {
    let report = Session::new(codex())
        .play(json!([
            cx::collab(false, "s1", "spawnAgent", &[]),
            cx::collab(true, "s1", "spawnAgent", &["t1"]),
            cx::started("t1", "u1"),
            cx::collab(false, "s2", "spawnAgent", &[]),
            cx::collab(true, "s2", "spawnAgent", &["t2"]),
            cx::started("t2", "u2"),
            cx::item("t1", "u1", true, json!({"type": "userMessage", "id": "p1"})),
            cx::collab(false, "w1", "wait", &["t1", "t2"]),
            // Codex numbers items per thread, so ids can repeat.
            cx::notify(
                "t1",
                "u1",
                "item/agentMessage/delta",
                json!({"itemId": "m", "delta": "One "})
            ),
            cx::notify(
                "t2",
                "u2",
                "item/agentMessage/delta",
                json!({"itemId": "m", "delta": "Two "})
            ),
            cx::notify(
                "$ROOT",
                "$TURN",
                "item/agentMessage/delta",
                json!({"itemId": "m", "delta": "Root "})
            ),
            cx::said("t1", "u1", "m", "One done"),
            cx::command("t2", "u2", "ls", "inProgress"),
            cx::command("t2", "u2", "ls", "completed"),
            cx::said("t2", "u2", "m", "Two done"),
            cx::usage("t1", "u1"),
            cx::usage("$ROOT", "$TURN"),
            cx::notify(
                "t1",
                "u1",
                "turn/plan/updated",
                json!({"plan": [{"step": "Read", "status": "completed"}]})
            ),
            cx::ended("t1", "u1", "completed"),
            // What trails a finished turn does not reopen it.
            cx::notify(
                "t1",
                "u1",
                "item/agentMessage/delta",
                json!({"itemId": "x", "delta": "late"})
            ),
            cx::ended("t2", "u2", "completed"),
            cx::collab(true, "w1", "wait", &["t1", "t2"]),
            cx::said("$ROOT", "$TURN", "m", "Root done"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to agent (completed)",
            "  said One done (completed)",
            "  plan [x] Read (streaming)",
            "tool Delegate to agent (completed)",
            "  said Two done (completed)",
            "  tool run ls (completed)",
            "tool Wait for agents (completed)",
        ]
    );
    assert_eq!(report.said(), ["Root done"]);
    // The context meter is the conversation's.
    assert_eq!(report.usage_reports, 1);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn a_nested_codex_sub_agent_asks_and_is_answered() {
    let patch = json!({"type": "fileChange", "id": "patch", "status": "inProgress",
        "changes": [{"path": "/work/notes.txt", "kind": {"type": "update"}, "diff": "+hi"}]});
    let mut asks_patch = cx::notify(
        "writer",
        "wt",
        "item/fileChange/requestApproval",
        json!({"itemId": "patch"}),
    );
    asks_patch["id"] = json!(41);
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "relay", "relay"),
        cx::started("relay", "rt"),
        cx::spawned("relay", "rt", "writer", "relay/writer"),
        cx::started("writer", "wt"),
        cx::command("writer", "wt", "make", "inProgress"),
        cx::asks("writer", "wt", "make"),
        {"await": 1},
        cx::command("writer", "wt", "make", "completed"),
        cx::item("writer", "wt", false, patch),
        asks_patch,
        {"await": 2},
        cx::activity("relay", "rt", "done-writer", "completed", "writer"),
        cx::ended("writer", "wt", "completed"),
        // A sub-agent may message the thread that launched it.
        cx::activity("relay", "rt", "note", "interacted", "$ROOT"),
        cx::ended("relay", "rt", "completed"),
        cx::said("$ROOT", "$TURN", "m", "$RECEIVED"),
        cx::ended("$ROOT", "$TURN", "completed"),
    ]);
    for (mode, asked) in [
        (
            RuntimeMode::ApprovalRequired,
            vec!["Run `run make`", "Apply changes to /work/notes.txt"],
        ),
        (RuntimeMode::AutoAcceptEdits, vec!["Run `run make`"]),
        (RuntimeMode::FullAccess, vec![]),
    ] {
        let mut session = Session::new(codex());
        session.mode = mode;
        let report = session.play(script.clone()).await;
        let prompts: Vec<&str> = report.asked.iter().map(|asked| asked.2.as_str()).collect();
        assert_eq!(prompts, asked);
        assert!(
            report
                .askers()
                .iter()
                .all(|asker| *asker == Some("Delegate to writer"))
        );
        // Every request is answered, whether or not the user had to.
        assert_eq!(
            report.said()[0].matches(r#""decision":"accept""#).count(),
            2
        );
        assert_eq!(
            report.outline(),
            [
                "tool Delegate to relay (completed)",
                "  tool Delegate to writer (completed)",
                "    tool run make (completed)",
                "    tool Edit /work/notes.txt (completed)",
                "  tool Message $ROOT (completed)"
                    .replace("$ROOT", "thr-1")
                    .as_str(),
            ]
        );
    }
}

#[tokio::test]
async fn a_codex_sub_agent_can_ask_a_question() {
    let mut question = cx::notify(
        "child",
        "ct",
        "item/tool/requestUserInput",
        json!({
        "itemId": "q", "questions": [{"id": "db", "header": "Database", "question": "Which one?",
        "isOther": false, "isSecret": false, "options": [{"label": "SQLite", "description": ""}]}]}),
    );
    question["id"] = json!(42);
    let report = Session::new(codex())
        .play(json!([
            cx::spawned("$ROOT", "$TURN", "child", "helper"),
            cx::started("child", "ct"),
            question,
            {"await": 1},
            cx::notify("child", "ct", "serverRequest/resolved", json!({"requestId": 42})),
            cx::ended("child", "ct", "completed"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert_eq!(report.asked[0].1, ProviderRequestKind::UserInput);
    assert_eq!(report.askers(), [Some("Delegate to helper")]);
}

#[tokio::test]
async fn a_failed_codex_sub_agent_fails_its_launch_and_not_the_turn() {
    let mut failed = cx::ended("child", "ct", "failed");
    failed["params"]["turn"]["error"] = json!({"message": "out of quota"});
    let report = Session::new(codex())
        .play(json!([
            cx::spawned("$ROOT", "$TURN", "child", "helper"),
            cx::started("child", "ct"),
            cx::command("child", "ct", "make", "inProgress"),
            cx::notify(
                "child",
                "ct",
                "error",
                json!({"error": {"message": "retry"}, "willRetry": true})
            ),
            failed,
            cx::said("$ROOT", "$TURN", "m", "It failed."),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to helper (failed)",
            "  tool run make (failed)",
            "  error out of quota (failed)",
        ]
    );
    assert_eq!(report.said(), ["It failed."]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn a_codex_sub_agent_continues_in_a_later_turn() {
    let session = Session::new(codex());
    session
        .play(json!([
            cx::collab(true, "s1", "spawnAgent", &["t1"]),
            cx::collab(true, "s2", "spawnAgent", &["t2"]),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    let report = session
        .play(json!([
            // Resumed on purpose: its work goes under the call that did it.
            cx::collab(true, "r", "resumeAgent", &["t1"]),
            cx::collab(true, "i", "sendInput", &["t1"]),
            cx::started("t1", "u3"),
            cx::said("t1", "u3", "m", "Continued."),
            cx::ended("t1", "u3", "completed"),
            // Only starts now: no call in this turn accounts for it.
            cx::said("t2", "u2", "m", "Still going."),
            cx::ended("t2", "u2", "completed"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool Resume agent (completed)",
            "  said Continued. (completed)",
            "tool Message agent (completed)",
            "tool Sub-agent (completed)",
            "  said Still going. (completed)",
        ]
    );
}

#[tokio::test]
async fn stopping_a_codex_turn_stops_its_sub_agents() {
    let report = Session::new(codex())
        .stop(
            json!([
                cx::spawned("$ROOT", "$TURN", "done", "done"),
                cx::started("done", "dt"),
                cx::ended("done", "dt", "completed"),
                cx::spawned("$ROOT", "$TURN", "busy", "busy"),
                cx::started("busy", "bt"),
                cx::spawned("$ROOT", "$TURN", "slow", "slow"),
                cx::command("busy", "bt", "make", "inProgress"),
                {"await": 2},
                // This one only starts once the user has stopped the turn.
                cx::started("slow", "st"),
                {"await": 3},
                cx::said("$ROOT", "$TURN", "m", "$RECEIVED"),
                cx::ended("busy", "bt", "interrupted"),
                cx::ended("$ROOT", "$TURN", "interrupted"),
            ]),
            works,
        )
        .await;
    let received = report.said().concat();
    for thread in ["thr-1", "busy", "slow"] {
        assert_eq!(
            received.matches(&format!(r#""{thread}""#)).count(),
            1,
            "{received}"
        );
    }
    assert!(!received.contains("done"), "{received}");
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to done (completed)",
            "tool Delegate to busy (cancelled)",
            "  tool run make (cancelled)",
            "tool Delegate to slow (cancelled)",
        ]
    );
    assert_eq!(report.outcome, Some(TerminalRunStatus::Interrupted));
}

#[tokio::test]
async fn a_thread_codex_never_introduced_is_still_refused() {
    let report = Session::new(codex())
        .play(json!([
            cx::said("stranger", "s", "m", "Not yours."),
            cx::asks("stranger", "s", "rm"),
            {"await": 1},
            cx::said("$ROOT", "$TURN", "m", "$RECEIVED"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert!(report.asked.is_empty() && report.items.is_empty());
    assert!(report.said().concat().contains("no active Meridian turn"));
}

#[tokio::test]
async fn a_codex_turn_lasts_until_its_sub_agents_are_done() {
    let report = Session::new(codex())
        .play(json!([
            cx::spawned("$ROOT", "$TURN", "child", "helper"),
            cx::started("child", "ct"),
            cx::said("$ROOT", "$TURN", "m", "Launched."),
            cx::ended("$ROOT", "$TURN", "completed"),
            cx::command("child", "ct", "make", "inProgress"),
            cx::asks("child", "ct", "make"),
            {"await": 1},
            cx::command("child", "ct", "make", "completed"),
            cx::said("child", "ct", "m", "$RECEIVED"),
            cx::ended("child", "ct", "completed"),
        ]))
        .await;
    assert_eq!(report.askers(), [Some("Delegate to helper")]);
    let outline = report.outline();
    assert_eq!(
        outline[..2],
        [
            "tool Delegate to helper (completed)",
            "  tool run make (completed)"
        ]
    );
    assert!(
        outline[2].contains(r#""decision":"accept""#),
        "{}",
        outline[2]
    );
    assert_eq!(report.said(), ["Launched."]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

/// The first report of the command `run make`.
fn works(event: &ProviderEvent) -> bool {
    matches!(event, ProviderEvent::TurnItemUpdate { title: Some(title), .. } if title == "run make")
}

#[tokio::test]
async fn stopping_after_the_reply_stops_only_the_sub_agents() {
    let session = Session::new(codex());
    let report = session
        .stop(
            json!([
                cx::spawned("$ROOT", "$TURN", "child", "helper"),
                cx::started("child", "ct"),
                cx::said("$ROOT", "$TURN", "m", "Launched."),
                cx::ended("$ROOT", "$TURN", "completed"),
                cx::command("child", "ct", "make", "inProgress"),
            ]),
            works,
        )
        .await;
    assert_eq!(report.outcome, Some(TerminalRunStatus::Interrupted));
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to helper (cancelled)",
            "  tool run make (cancelled)"
        ]
    );
    let received = session
        .play(json!([
            {"await": 1},
            cx::said("$ROOT", "$TURN", "m", "$RECEIVED"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await
        .said()
        .concat();
    assert_eq!(received, r#"[{"interrupt":"child"}]"#);
}

#[tokio::test]
async fn a_message_after_the_reply_reaches_codex_while_sub_agents_work() {
    let session = Session::new(codex());
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "child", "helper"),
        cx::started("child", "ct"),
        cx::said("$ROOT", "$TURN", "m", "Launched."),
        cx::ended("$ROOT", "$TURN", "completed"),
        cx::command("child", "ct", "make", "inProgress"),
    ]);
    let mut message = session.request(String::new()).prompt;
    message.text = format!(
        "script:{}",
        json!([
            cx::said("$ROOT", "$TURN", "m2", "Noted."),
            cx::command("child", "ct", "make", "completed"),
            cx::ended("child", "ct", "completed"),
            cx::ended("$ROOT", "$TURN", "completed"),
        ])
    );
    let (sent, delivery) = tokio::sync::oneshot::channel();
    let mut sent = Some(sent);
    let report = session
        .play_with(script, |event, run_id| {
            if let Some(sent) = sent.take_if(|_| works(event)) {
                let (provider, thread_id, run_id, message) = (
                    session.provider.clone(),
                    session.thread_id.clone(),
                    run_id.clone(),
                    message.clone(),
                );
                tokio::spawn(async move {
                    let delivery = provider
                        .steer_turn(&thread_id, &run_id, &message, &[])
                        .await;
                    let _ = sent.send(delivery);
                });
            }
        })
        .await;
    assert_eq!(delivery.await.unwrap().unwrap(), SteerDelivery::Accepted);
    assert_eq!(report.said(), ["Launched.", "Noted."]);
    assert_eq!(
        report.outline(),
        [
            "tool Delegate to helper (completed)",
            "  tool run make (completed)"
        ]
    );
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn a_closed_codex_sub_agent_does_not_hold_the_turn() {
    let report = Session::new(codex())
        .play(json!([
            cx::spawned("$ROOT", "$TURN", "child", "helper"),
            cx::started("child", "ct"),
            cx::ended("$ROOT", "$TURN", "completed"),
            {"method": "thread/closed", "params": {"threadId": "child"}},
        ]))
        .await;
    assert_eq!(report.outline(), ["tool Delegate to helper (cancelled)"]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn an_approval_the_agent_takes_back_is_closed_during_the_turn() {
    for (provider, script) in [
        (
            claude(),
            json!([
                acp::asks(None, "make", "execute"),
                {"jsonrpc": "2.0", "method": "$/cancel_request", "params": {"requestId": 77}},
                acp::ends("end_turn"),
            ]),
        ),
        (
            codex(),
            json!([
                cx::spawned("$ROOT", "$TURN", "child", "helper"),
                cx::started("child", "ct"),
                cx::asks("child", "ct", "make"),
                cx::ended("child", "ct", "interrupted"),
                cx::notify(
                    "child",
                    "ct",
                    "serverRequest/resolved",
                    json!({"requestId": 40})
                ),
                cx::ended("$ROOT", "$TURN", "completed"),
            ]),
        ),
    ] {
        let mut session = Session::new(provider);
        session.decision = None;
        let report = session.play(script).await;
        assert_eq!((report.asked.len(), report.withdrawn), (1, 1));
        assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    }
}

#[tokio::test]
async fn an_answered_approval_is_not_taken_back() {
    let report = Session::new(codex())
        .play(json!([
            cx::asks("$ROOT", "$TURN", "make"),
            {"await": 1},
            // Codex reports every request it is done with.
            cx::notify("$ROOT", "$TURN", "serverRequest/resolved", json!({"requestId": 40})),
            cx::ended("$ROOT", "$TURN", "completed"),
        ]))
        .await;
    assert_eq!((report.asked.len(), report.withdrawn), (1, 0));
}
