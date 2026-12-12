//! Opt-in smoke tests against real agents installed on this machine.
//!
//! MERIDIAN_ACP_SMOKE="opencode acp" cargo test -p meridian-provider --test real_agent -- --ignored --nocapture
//! cargo test -p meridian-provider --test real_agent real_codex -- --ignored --nocapture
//!
//! Set MERIDIAN_ACP_SMOKE_MODEL to exercise the agent's model switch, and
//! MERIDIAN_CODEX_SMOKE to point at a specific `codex` binary.

use chrono::Utc;
use meridian_core::domain::PermissionDecision;
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, Run, RunStatus,
    RuntimeMode, Thread,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::codex::{CodexConfig, CodexProvider};
use meridian_provider::{
    AutoPermissionHandler, PermissionHandler, PermissionRequest, ProviderDriver, ProviderError,
    ProviderEvent, ProviderTurnRequest,
};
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
    smoke(&provider, request).await;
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
    smoke(&provider, request).await;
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
    }
}

async fn smoke(provider: &dyn ProviderDriver, request: ProviderTurnRequest) {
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
            _ => {}
        }
    }
    eprintln!(
        "elapsed={:?} status={status:?} items={kinds:?} text={text:?}",
        started.elapsed()
    );
    provider.close_thread(thread_id).await.unwrap();
    assert_eq!(status, Some(TerminalRunStatus::Completed));
    assert!(text.to_lowercase().contains("pong"));
}
