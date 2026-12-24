//! Opt-in smoke tests against real agents installed on this machine.
//!
//! MERIDIAN_ACP_SMOKE="opencode acp" cargo test -p meridian-provider --test real_agent -- --ignored --nocapture
//! cargo test -p meridian-provider --test real_agent real_codex -- --ignored --nocapture
//!
//! Set MERIDIAN_ACP_SMOKE_MODEL to exercise the agent's model switch,
//! MERIDIAN_CODEX_SMOKE to point at a specific `codex` binary, and
//! MERIDIAN_CLAUDE_SMOKE at the Claude adapter's command.

use chrono::Utc;
use meridian_core::domain::PermissionDecision;
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, Run, RunStatus,
    RuntimeMode, Thread, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::codex::{CodexConfig, CodexProvider};
use meridian_provider::{
    AutoPermissionHandler, PermissionHandler, PermissionRequest, ProviderDriver, ProviderError,
    ProviderEvent, ProviderTurnRequest, SteerDelivery, SubAgentMessage,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

#[tokio::test]
#[ignore = "requires an installed, signed-in ACP agent"]
async fn real_agent_answers_a_prompt() {
    let spec = std::env::var("MERIDIAN_ACP_SMOKE").expect("set MERIDIAN_ACP_SMOKE");
    let mut parts = spec.split_whitespace().map(str::to_owned);
    let program = parts.next().expect("program");
    let provider = AcpProvider::new(AcpProviderConfig {
        instance_id: program.clone(),
        display_name: program.clone(),
        program,
        args: parts.collect(),
        env: vec![],
        mcp_servers: serde_json::json!([]),
    });
    let request = smoke_request("Reply with exactly the single word: pong. Do not use any tools.");
    let (reply, _) = smoke(&provider, request).await;
    assert!(reply.to_lowercase().contains("pong"), "{reply}");
}

#[tokio::test]
#[ignore = "requires an installed, signed-in ACP agent"]
async fn real_agent_keeps_a_conversation_across_restarts() {
    let spec = std::env::var("MERIDIAN_ACP_SMOKE").expect("set MERIDIAN_ACP_SMOKE");
    keeps_a_conversation_across_restarts(|| {
        let mut parts = spec.split_whitespace().map(str::to_owned);
        let program = parts.next().expect("program");
        Box::new(AcpProvider::new(AcpProviderConfig {
            instance_id: "smoke".to_owned(),
            display_name: "smoke".to_owned(),
            program,
            args: parts.collect(),
            env: vec![],
            mcp_servers: serde_json::json!([]),
        }))
    })
    .await;
}

#[tokio::test]
#[ignore = "requires an installed, signed-in Codex CLI"]
async fn real_codex_keeps_a_conversation_across_restarts() {
    keeps_a_conversation_across_restarts(|| Box::new(codex_provider())).await;
}

/// The agent's own session survives its process, and a new session accepts the
/// record Meridian gives it instead. Each `agent` call is a fresh process.
async fn keeps_a_conversation_across_restarts(agent: impl Fn() -> Box<dyn ProviderDriver>) {
    let first = smoke_request("Remember the code word MARIGOLD. Reply with only: ok");
    let workspace = first.workspace_root.clone();
    let (_, session) = smoke(agent().as_ref(), first).await;
    let session = session.expect("the agent's session was not reported");

    let ask = "What was the code word? Reply with only that word. Do not use any tools.";
    let mut reopened = smoke_request(ask);
    reopened.workspace_root = workspace;
    reopened.conversation.session_id = Some(session.clone());
    let (reply, reloaded) = smoke(agent().as_ref(), reopened).await;
    assert_eq!(reloaded.as_deref(), Some(session.as_str()), "not reloaded");
    assert!(reply.contains("MARIGOLD"), "{reply}");

    let mut restored = smoke_request(ask);
    restored.conversation.history = Some(
        "<meridian-history>\nUser: Remember the code word SAFFRON.\n\nYou: ok\n</meridian-history>"
            .to_owned(),
    );
    let (reply, _) = smoke(agent().as_ref(), restored).await;
    assert!(reply.contains("SAFFRON"), "{reply}");
}

#[tokio::test]
#[ignore = "requires an installed, signed-in Codex CLI"]
async fn real_codex_answers_a_prompt() {
    let provider = codex_provider();
    let models = timeout(Duration::from_secs(60), provider.list_models("/tmp"))
        .await
        .expect("model/list timed out")
        .expect("model/list failed");
    eprintln!(
        "models={:?}",
        models.iter().map(|model| &model.id).collect::<Vec<_>>()
    );
    assert!(!models.is_empty());
    assert!(
        models
            .iter()
            .any(|model| !model.reasoning_efforts.is_empty()),
        "codex did not advertise model reasoning efforts"
    );
    let request = smoke_request("Reply with exactly the single word: pong. Do not use any tools.");
    let (reply, _) = smoke(&provider, request).await;
    assert!(reply.to_lowercase().contains("pong"), "{reply}");
}

#[derive(Debug, Default)]
struct DeclineAll(Mutex<Vec<PermissionRequest>>);

#[async_trait::async_trait]
impl PermissionHandler for DeclineAll {
    async fn request_permission(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, ProviderError> {
        self.0.lock().unwrap().push(request);
        Ok(PermissionDecision::Decline)
    }
}

#[tokio::test]
#[ignore = "requires an installed, signed-in Codex CLI"]
async fn real_codex_asks_before_writing() {
    let provider = codex_provider();
    let handler = Arc::new(DeclineAll::default());
    let mut request = smoke_request(
        "Create a file named approval.txt containing hi in the current directory, then reply done.",
    );
    request.permission_handler = handler.clone();
    let workspace = std::path::PathBuf::from(&request.workspace_root);
    let thread_id = request.thread.id.clone();
    let (events, mut rx) = mpsc::channel(4096);
    timeout(
        Duration::from_secs(180),
        provider.start_turn(request, events),
    )
    .await
    .expect("turn timed out")
    .expect("turn failed");
    let mut surfaced = 0;
    while let Ok(event) = rx.try_recv() {
        if let ProviderEvent::PermissionRequested { kind, prompt, .. } = event {
            eprintln!("permission {kind:?}: {prompt}");
            surfaced += 1;
        }
    }
    provider.close_thread(thread_id).await.unwrap();
    assert!(surfaced > 0, "codex wrote without asking");
    assert_eq!(handler.0.lock().unwrap().len(), surfaced);
    assert!(!workspace.join("approval.txt").exists());
}

#[tokio::test]
#[ignore = "requires an installed, signed-in Codex CLI"]
async fn real_codex_sub_agents_take_messages_and_stop() {
    let provider = Arc::new(codex_provider());
    let mut request = smoke_request(
        "Use your sub-agent tool to spawn exactly two sub-agents at once, and do no work \
         yourself. The task of the first: \"Run the shell command `sleep 25`. If the user has \
         sent you a code word by then, reply with only that code word, otherwise reply NONE.\" \
         The task of the second: \"Run the shell command `sleep 170`, then reply LATE.\" Wait \
         for both to end, however they end, never start them again, then reply with only: done",
    );
    request.thread.runtime_mode = RuntimeMode::FullAccess;
    let (thread_id, run_id) = (request.thread.id.clone(), request.run.id.clone());
    let (events, mut rx) = mpsc::channel(4096);
    let turn = {
        let provider = provider.clone();
        tokio::spawn(async move { provider.start_turn(request, events).await })
    };
    let mut statuses = HashMap::new();
    let mut sleeping = HashMap::<String, TurnItemId>::new();
    let mut said = HashMap::<TurnItemId, String>::new();
    let mut outcome = None;
    timeout(Duration::from_secs(160), async {
        while let Some(event) = rx.recv().await {
            match event {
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
                    statuses.insert(item_id.clone(), status);
                    let Some(launch) = parent_item_id else {
                        continue;
                    };
                    let title = title.unwrap_or_default();
                    for (command, stop) in [("sleep 25", false), ("sleep 170", true)] {
                        if !title.contains(command) || sleeping.contains_key(command) {
                            continue;
                        }
                        eprintln!("at work: {title}");
                        sleeping.insert(command.to_owned(), launch.clone());
                        let delivery = if stop {
                            provider.stop_sub_agent(&thread_id, &run_id, &launch).await
                        } else {
                            let message = SubAgentMessage {
                                id: &TurnItemId::new(),
                                text: "The code word is MARIGOLD.",
                            };
                            provider
                                .message_sub_agent(&thread_id, &run_id, &launch, message)
                                .await
                        };
                        assert_eq!(delivery.unwrap(), SteerDelivery::Accepted);
                    }
                    if kind == TurnItemKind::AssistantMessage
                        && let Some(text) = text
                    {
                        let said = said.entry(launch).or_default();
                        if !append_text {
                            said.clear();
                        }
                        said.push_str(&text);
                    }
                }
                ProviderEvent::TurnFinished { status, .. } => outcome = Some(status),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn timed out, so the stop did not take");
    turn.await.unwrap().unwrap();
    provider.close_thread(thread_id).await.unwrap();
    let (told, stopped) = (&sleeping["sleep 25"], &sleeping["sleep 170"]);
    eprintln!(
        "said={said:?} statuses={:?} {:?}",
        statuses[told], statuses[stopped]
    );
    assert_eq!(outcome, Some(TerminalRunStatus::Completed));
    assert_eq!(statuses[stopped], TurnItemStatus::Cancelled);
    assert_eq!(statuses[told], TurnItemStatus::Completed);
    assert!(said[told].contains("MARIGOLD"));
}

#[tokio::test]
#[ignore = "requires an installed, signed-in claude-agent-acp"]
async fn real_claude_sub_agent_is_stopped() {
    let provider = Arc::new(claude_provider());
    let mut request = smoke_request(
        "Use your Agent tool to start two sub-agents at once, and do no work yourself. The task \
         of the first: \"Run the shell command `sleep 25`, then reply DONE.\" The task of the \
         second: \"Run the shell command `sleep 170`, then reply LATE.\" Wait for both to end, \
         however they end, never start them again, then reply with only: done",
    );
    request.thread.runtime_mode = RuntimeMode::FullAccess;
    let (thread_id, run_id) = (request.thread.id.clone(), request.run.id.clone());
    let (events, mut rx) = mpsc::channel(4096);
    let turn = {
        let provider = provider.clone();
        tokio::spawn(async move { provider.start_turn(request, events).await })
    };
    let mut statuses = HashMap::new();
    let mut sleeping = HashMap::<&str, TurnItemId>::new();
    let mut outcome = None;
    timeout(Duration::from_secs(160), async {
        while let Some(event) = rx.recv().await {
            match event {
                ProviderEvent::TurnItemUpdate {
                    item_id,
                    parent_item_id,
                    status,
                    title,
                    ..
                } => {
                    statuses.insert(item_id, status);
                    let (Some(launch), Some(title)) = (parent_item_id, title) else {
                        continue;
                    };
                    for command in ["sleep 25", "sleep 170"] {
                        if !title.contains(command) || sleeping.contains_key(command) {
                            continue;
                        }
                        eprintln!("at work: {title}");
                        sleeping.insert(command, launch.clone());
                        if command == "sleep 170" {
                            let stopped = provider.stop_sub_agent(&thread_id, &run_id, &launch);
                            assert_eq!(stopped.await.unwrap(), SteerDelivery::Accepted);
                        }
                    }
                }
                ProviderEvent::TurnFinished { status, .. } => outcome = Some(status),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn timed out, so the stop did not take");
    turn.await.unwrap().unwrap();
    provider.close_thread(thread_id).await.unwrap();
    assert_eq!(outcome, Some(TerminalRunStatus::Completed));
    assert_eq!(statuses[&sleeping["sleep 170"]], TurnItemStatus::Cancelled);
    assert_eq!(statuses[&sleeping["sleep 25"]], TurnItemStatus::Completed);
}

fn claude_provider() -> AcpProvider {
    let command = std::env::var("MERIDIAN_CLAUDE_SMOKE");
    let command = command.unwrap_or_else(|_| "claude-agent-acp".to_owned());
    let mut words = command.split_whitespace().map(str::to_owned);
    AcpProvider::new(AcpProviderConfig {
        instance_id: "claude".to_owned(),
        display_name: "Claude Code".to_owned(),
        program: words.next().expect("MERIDIAN_CLAUDE_SMOKE is empty"),
        args: words.collect(),
        env: vec![],
        mcp_servers: serde_json::json!([]),
    })
}

fn codex_provider() -> CodexProvider {
    let program = std::env::var("MERIDIAN_CODEX_SMOKE").unwrap_or_else(|_| "codex".to_owned());
    CodexProvider::new(CodexConfig {
        instance_id: "codex".to_owned(),
        display_name: "Codex".to_owned(),
        program,
        args: vec!["app-server".to_owned()],
        env: vec![],
    })
}

/// A turn request in a fresh workspace that lives as long as the process.
fn smoke_request(prompt: &str) -> ProviderTurnRequest {
    let workspace = tempfile::tempdir().unwrap().keep();
    let now = Utc::now();
    let thread_id = ThreadId::new();
    let run_id = RunId::new();
    let message_id = MessageId::new();
    ProviderTurnRequest {
        thread: Thread {
            id: thread_id.clone(),
            project_id: ProjectId::new(),
            title: "smoke".to_owned(),
            title_state: Default::default(),
            model_selection: ModelSelection {
                provider_instance_id: "smoke".to_owned(),
                model: std::env::var("MERIDIAN_ACP_SMOKE_MODEL").ok(),
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::ApprovalRequired,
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
            thread_id: thread_id.clone(),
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
            thread_id: thread_id.clone(),
            run_id: Some(run_id),
            role: MessageRole::User,
            text: prompt.to_owned(),
            attachments: vec![],
            status: MessageStatus::Completed,
            created_at: now,
            updated_at: now,
        },
        attachments: vec![],
        workspace_root: workspace.display().to_string(),
        permission_handler: Arc::new(AutoPermissionHandler),
        conversation: Default::default(),
        tool_servers: Vec::new(),
    }
}

/// Runs one turn and returns the reply and the session the agent took it in.
async fn smoke(
    provider: &dyn ProviderDriver,
    request: ProviderTurnRequest,
) -> (String, Option<String>) {
    let thread_id = request.thread.id.clone();
    let (events, mut rx) = mpsc::channel(4096);
    let started = std::time::Instant::now();
    timeout(
        Duration::from_secs(180),
        provider.start_turn(request, events),
    )
    .await
    .expect("turn timed out")
    .expect("turn failed");
    let mut text = String::new();
    let mut status = None;
    let mut session = None;
    let mut kinds = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            ProviderEvent::AssistantDelta { text: delta, .. } => text.push_str(&delta),
            ProviderEvent::TurnFinished {
                status: s, error, ..
            } => {
                status = Some(s);
                if let Some(error) = error {
                    eprintln!("turn error: {error}");
                }
            }
            ProviderEvent::TurnItemUpdate { kind, .. } => kinds.push(format!("{kind:?}")),
            ProviderEvent::SessionBound { session_id, .. } => session = Some(session_id),
            _ => {}
        }
    }
    eprintln!(
        "elapsed={:?} status={status:?} items={kinds:?} text={text:?}",
        started.elapsed()
    );
    provider.close_thread(thread_id).await.unwrap();
    assert_eq!(status, Some(TerminalRunStatus::Completed));
    (text, session)
}
