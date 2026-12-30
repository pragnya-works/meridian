#[path = "acp_provider/access.rs"]
mod access;
#[path = "acp_provider/sessions.rs"]
mod sessions;
#[path = "acp_provider/steering.rs"]
mod steering;
#[path = "acp_provider/turns.rs"]
mod turns;

use async_trait::async_trait;
use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, PermissionDecision, Run,
    RunStatus, RuntimeMode, Thread,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::{
    IsolatedPrompt, PermissionHandler, PermissionRequest, ProviderDriver, ProviderError,
    ProviderEvent, ProviderTurnRequest,
};
use std::sync::Arc;
use steering::provider_config;
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

#[derive(Debug)]
struct FixedDecision(PermissionDecision);

#[async_trait]
impl PermissionHandler for FixedDecision {
    async fn request_permission(
        &self,
        _request: PermissionRequest,
    ) -> Result<PermissionDecision, ProviderError> {
        Ok(self.0.clone())
    }
}

#[derive(Debug)]
struct NeverAnswers;

#[async_trait]
impl PermissionHandler for NeverAnswers {
    async fn request_permission(
        &self,
        _request: PermissionRequest,
    ) -> Result<PermissionDecision, ProviderError> {
        std::future::pending().await
    }
}

struct TurnSpec<'a> {
    prompt: &'a str,
    runtime_mode: RuntimeMode,
    interaction_mode: InteractionMode,
    model: Option<&'a str>,
    effort: Option<&'a str>,
    workspace_root: String,
    decision: PermissionDecision,
}

impl<'a> TurnSpec<'a> {
    fn new(prompt: &'a str) -> Self {
        Self {
            prompt,
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            model: None,
            effort: None,
            workspace_root: std::env::temp_dir().display().to_string(),
            decision: PermissionDecision::Accept,
        }
    }
}

fn request(spec: &TurnSpec<'_>, thread_id: ThreadId) -> ProviderTurnRequest {
    let now = Utc::now();
    let run_id = RunId::new();
    let message_id = MessageId::new();
    ProviderTurnRequest {
        thread: Thread {
            id: thread_id.clone(),
            project_id: ProjectId::new(),
            title: "ACP test".to_owned(),
            title_state: Default::default(),
            model_selection: ModelSelection {
                provider_instance_id: "acp-mock".to_owned(),
                model: spec.model.map(str::to_owned),
                options: spec
                    .effort
                    .map(|effort| ("effort".to_owned(), serde_json::json!(effort)))
                    .into_iter()
                    .collect(),
            },
            runtime_mode: spec.runtime_mode.clone(),
            interaction_mode: spec.interaction_mode.clone(),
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
            thread_id,
            run_id: Some(run_id),
            role: MessageRole::User,
            text: spec.prompt.to_owned(),
            attachments: vec![],
            status: MessageStatus::Completed,
            created_at: now,
            updated_at: now,
        },
        attachments: vec![],
        workspace_root: spec.workspace_root.clone(),
        permission_handler: Arc::new(FixedDecision(spec.decision.clone())),
        conversation: Default::default(),
        tool_servers: Vec::new(),
    }
}

fn provider() -> AcpProvider {
    AcpProvider::new(provider_config())
}

async fn run_turn(provider: &AcpProvider, spec: TurnSpec<'_>) -> Vec<ProviderEvent> {
    run_turn_on(provider, spec, ThreadId::new()).await
}

async fn run_turn_on(
    provider: &AcpProvider,
    spec: TurnSpec<'_>,
    thread_id: ThreadId,
) -> Vec<ProviderEvent> {
    run_request(provider, request(&spec, thread_id)).await
}

async fn run_request(provider: &AcpProvider, request: ProviderTurnRequest) -> Vec<ProviderEvent> {
    let (events, mut rx) = mpsc::channel(512);
    timeout(
        Duration::from_secs(60),
        provider.start_turn(request, events),
    )
    .await
    .expect("ACP turn timed out")
    .expect("ACP turn failed");
    let mut collected = Vec::new();
    while let Ok(event) = rx.try_recv() {
        collected.push(event);
    }
    collected
}

fn assistant_text(events: &[ProviderEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::AssistantDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn finished(events: &[ProviderEvent]) -> Option<TerminalRunStatus> {
    events.iter().find_map(|event| match event {
        ProviderEvent::TurnFinished { status, .. } => Some(*status),
        _ => None,
    })
}

#[tokio::test]
async fn acp_delivers_images_only_when_advertised_and_can_read_an_attached_file() {
    use meridian_core::domain::Attachment;
    use meridian_provider::ProviderAttachment;

    let outside = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let png = b"\x89PNG\r\n\x1a\n";
    let files = [
        (
            "details.txt",
            "text/plain",
            b"attachment file bytes".as_slice(),
        ),
        ("pixel.png", "image/png", png),
    ]
    .map(|(name, media_type, bytes)| {
        let path = outside.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        ProviderAttachment {
            metadata: Attachment {
                name: name.into(),
                size: bytes.len(),
                media_type: media_type.into(),
                sha256: String::new(),
            },
            path,
        }
    });
    for images in [false, true] {
        let provider = AcpProvider::new(AcpProviderConfig {
            instance_id: "acp-mock".to_owned(),
            display_name: "ACP mock".to_owned(),
            program: env!("CARGO_BIN_EXE_acp_mock_agent").to_owned(),
            args: vec![],
            env: images
                .then(|| ("MOCK_IMAGE_INPUT".into(), "1".into()))
                .into_iter()
                .collect(),
            mcp_servers: serde_json::json!([]),
        });
        let mut input = request(
            &TurnSpec {
                workspace_root: workspace.path().display().to_string(),
                runtime_mode: RuntimeMode::ApprovalRequired,
                ..TurnSpec::new("inspect attachment fixture")
            },
            ThreadId::new(),
        );
        input.attachments = files.to_vec();
        let (events, mut rx) = mpsc::channel(32);
        timeout(Duration::from_secs(60), provider.start_turn(input, events))
            .await
            .unwrap()
            .unwrap();
        let collected = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
        assert_eq!(finished(&collected), Some(TerminalRunStatus::Completed));
        assert_eq!(assistant_text(&collected), "read: attachment file bytes");
    }
}

#[tokio::test]
async fn acp_title_generation_uses_an_isolated_plan_mode_session() {
    let provider = provider();
    run_turn(&provider, TurnSpec::new("seed the session")).await;
    assert!(provider.descriptor().capabilities.isolated_prompts);

    let seed = request(&TurnSpec::new("title seed"), ThreadId::new());
    let result = timeout(
        Duration::from_secs(60),
        provider.answer_isolated_prompt(IsolatedPrompt {
            thread: seed.thread,
            prompt: "Create a concise title for this software-engineering conversation.".to_owned(),
            limit: meridian_provider::OutputLimit::Line,
        }),
    )
    .await
    .expect("ACP title generation timed out")
    .expect("ACP title generation failed");
    assert_eq!(
        result,
        Some("Mock conversation title [mode=plan]".to_owned())
    );
}
