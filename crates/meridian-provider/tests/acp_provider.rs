use async_trait::async_trait;
use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, PermissionDecision,
    ProviderRequestKind, Run, RunStatus, RuntimeMode, Thread, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::{
    IsolatedPrompt, PermissionHandler, PermissionRequest, ProviderDriver, ProviderError,
    ProviderEvent, ProviderTurnRequest, SteerDelivery,
};

use std::sync::Arc;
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
        Duration::from_secs(10),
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
async fn acp_moves_an_existing_thread_to_its_worktree_and_reuses_the_new_session() {
    let project = tempfile::tempdir().unwrap();
    let worktree = tempfile::tempdir().unwrap();
    let provider = provider();
    let thread_id = ThreadId::new();
    let mut spec = TurnSpec::new("write cwd fixture:local");
    spec.workspace_root = project.path().to_str().unwrap().to_owned();
    let local = run_request(&provider, request(&spec, thread_id.clone())).await;
    assert_eq!(finished(&local), Some(TerminalRunStatus::Completed));
    assert_eq!(assistant_text(&local), "1");

    for (name, writes) in [("isolated", "1"), ("follow-up", "2")] {
        let mut request = request(&spec, thread_id.clone());
        request.prompt.text = format!("write cwd fixture:{name}");
        request.thread.worktree_isolation = true;
        request.thread.worktree_path = Some(worktree.path().to_str().unwrap().to_owned());
        let events = run_request(&provider, request).await;
        assert_eq!(finished(&events), Some(TerminalRunStatus::Completed));
        assert_eq!(
            std::fs::read_to_string(project.path().join("cwd-fixture.txt")).unwrap(),
            "local\n",
            "an isolated turn wrote to the original checkout",
        );
        assert_eq!(assistant_text(&events), writes);
    }
    assert_eq!(
        std::fs::read_to_string(worktree.path().join("cwd-fixture.txt")).unwrap(),
        "isolated\nfollow-up\n",
    );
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
        timeout(Duration::from_secs(5), provider.start_turn(input, events))
            .await
            .unwrap()
            .unwrap();
        let collected = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
        assert_eq!(finished(&collected), Some(TerminalRunStatus::Completed));
        assert_eq!(assistant_text(&collected), "read: attachment file bytes");
    }
}

#[tokio::test]
async fn acp_turn_streams_text_and_completes_on_stop_reason() {
    let events = run_turn(&provider(), TurnSpec::new("hello from acp")).await;
    assert!(matches!(events[0], ProviderEvent::TurnStarted { .. }));
    assert_eq!(assistant_text(&events), "acp mock: hello from acp");
    let chunks = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::AssistantDelta { stream_timing, .. } => Some(stream_timing.unwrap()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(chunks.len() > 1);
    assert_eq!(chunks[0].elapsed_ms, 0);
    assert_eq!(chunks[0].first_chunk_bytes, chunks[0].streamed_bytes);
    assert_eq!(
        chunks.last().unwrap().streamed_bytes,
        "acp mock: hello from acp".len()
    );
    assert_eq!(finished(&events), Some(TerminalRunStatus::Completed));
    assert!(matches!(
        events.last(),
        Some(ProviderEvent::TurnFinished { .. })
    ));
}

#[tokio::test]
async fn usage_updates_report_context_without_splitting_the_reply() {
    let events = run_turn(&provider(), TurnSpec::new("measure context")).await;
    let usage = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::ContextUsage { usage, .. } => Some(*usage),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        usage,
        [meridian_core::domain::ContextUsage::new(
            53_000,
            Some(200_000)
        )],
        "an update without `used` is ignored"
    );
    let messages = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::AssistantDelta { message_id, .. } => Some(message_id),
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(messages.len(), 1, "usage is not timeline content");
    assert_eq!(assistant_text(&events), "acp mock: measure context");
}

#[tokio::test]
async fn tool_call_updates_merge_into_one_item_with_original_title() {
    let events = run_turn(&provider(), TurnSpec::new("hello tools")).await;
    let tools = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::TurnItemUpdate {
                kind: TurnItemKind::ToolCall,
                item_id,
                status,
                title,
                text,
                ..
            } => Some((item_id.clone(), status.clone(), title.clone(), text.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(tools.len(), 3);
    assert!(tools.iter().all(|tool| tool.0 == tools[0].0));
    assert_eq!(
        tools.iter().map(|tool| tool.1.clone()).collect::<Vec<_>>(),
        vec![
            TurnItemStatus::Pending,
            TurnItemStatus::Streaming,
            TurnItemStatus::Completed
        ]
    );
    assert!(
        tools
            .iter()
            .all(|tool| tool.2.as_deref() == Some("Run shell command"))
    );
    assert_eq!(tools[2].3.as_deref(), Some("Cargo.toml"));
}

#[tokio::test]
async fn thoughts_append_and_plan_renders_checklist() {
    let events = run_turn(&provider(), TurnSpec::new("hello")).await;
    let thoughts = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::TurnItemUpdate {
                kind: TurnItemKind::Reasoning,
                status,
                text,
                append_text,
                ..
            } => Some((status.clone(), text.clone(), *append_text)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        thoughts,
        vec![
            (
                TurnItemStatus::Streaming,
                Some("Planning ".to_owned()),
                true
            ),
            (TurnItemStatus::Streaming, Some("the work".to_owned()), true),
            (TurnItemStatus::Completed, None, false),
        ]
    );
    // The thought settles as soon as the agent moves on, not when the turn ends.
    let settled = events.iter().position(|event| {
        matches!(
            event,
            ProviderEvent::TurnItemUpdate {
                kind: TurnItemKind::Reasoning,
                status: TurnItemStatus::Completed,
                ..
            }
        )
    });
    let plan_started = events.iter().position(|event| {
        matches!(
            event,
            ProviderEvent::TurnItemUpdate {
                kind: TurnItemKind::Plan,
                ..
            }
        )
    });
    assert!(settled.unwrap() < plan_started.unwrap());
    let plan = events
        .iter()
        .find_map(|event| match event {
            ProviderEvent::TurnItemUpdate {
                kind: TurnItemKind::Plan,
                text,
                ..
            } => text.clone(),
            _ => None,
        })
        .unwrap();
    assert_eq!(plan, "[x] Inspect workspace\n[~] Answer");
}

#[tokio::test]
async fn full_access_auto_approves_without_surfacing_a_request() {
    let events = run_turn(&provider(), TurnSpec::new("needs permission")).await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ProviderEvent::PermissionRequested { .. }))
    );
    assert_eq!(assistant_text(&events), "acp mock: needs permission");
}

#[tokio::test]
async fn approval_required_surfaces_command_request_and_honours_decline() {
    let spec = TurnSpec {
        runtime_mode: RuntimeMode::ApprovalRequired,
        decision: PermissionDecision::Decline,
        ..TurnSpec::new("needs permission")
    };
    let events = run_turn(&provider(), spec).await;
    let (kind, prompt) = events
        .iter()
        .find_map(|event| match event {
            ProviderEvent::PermissionRequested { kind, prompt, .. } => {
                Some((kind.clone(), prompt.clone()))
            }
            _ => None,
        })
        .expect("permission request was not surfaced");
    assert_eq!(kind, ProviderRequestKind::Command);
    assert_eq!(prompt, "Run echo permission");
    assert_eq!(assistant_text(&events), "permission denied");
    assert_eq!(finished(&events), Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn agent_reads_workspace_files_through_the_client() {
    let workspace = tempfile::tempdir().unwrap();
    let file = workspace.path().join("notes.txt");
    std::fs::write(&file, "workspace secret sauce").unwrap();
    let prompt = format!("read:{}", file.display());
    let spec = TurnSpec {
        runtime_mode: RuntimeMode::ApprovalRequired,
        workspace_root: workspace.path().display().to_string(),
        ..TurnSpec::new(&prompt)
    };
    let events = run_turn(&provider(), spec).await;
    assert_eq!(assistant_text(&events), "read: workspace secret sauce");
}

#[tokio::test]
async fn reads_outside_the_workspace_are_refused_without_full_access() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::NamedTempFile::new().unwrap();
    let prompt = format!("read:{}", outside.path().display());
    let spec = TurnSpec {
        runtime_mode: RuntimeMode::AutoAcceptEdits,
        workspace_root: workspace.path().display().to_string(),
        ..TurnSpec::new(&prompt)
    };
    let events = run_turn(&provider(), spec).await;
    let text = assistant_text(&events);
    assert!(text.starts_with("read failed:"), "{text}");
    assert!(text.contains("outside the workspace"), "{text}");
}

#[tokio::test]
async fn unsupported_agent_requests_get_method_not_found() {
    let events = run_turn(&provider(), TurnSpec::new("unknown request")).await;
    assert_eq!(assistant_text(&events), "unknown rejected: -32601");
}

#[tokio::test]
async fn model_and_plan_mode_are_applied_before_the_prompt() {
    let spec = TurnSpec {
        model: Some("smart"),
        interaction_mode: InteractionMode::Plan,
        ..TurnSpec::new("hi")
    };
    let events = run_turn(&provider(), spec).await;
    assert_eq!(
        assistant_text(&events),
        "acp mock: hi [model=smart] [mode=plan]"
    );
}

#[tokio::test]
async fn config_option_agents_discover_apply_and_reset_model_specific_reasoning() {
    let provider = AcpProvider::new(AcpProviderConfig {
        instance_id: "acp-mock".to_owned(),
        display_name: "ACP mock".to_owned(),
        program: env!("CARGO_BIN_EXE_acp_mock_agent").to_owned(),
        args: vec![],
        env: vec![("MOCK_CONFIG_OPTIONS".to_owned(), "1".to_owned())],
        mcp_servers: serde_json::json!([]),
    });
    let cwd = std::env::temp_dir().display().to_string();
    let models = timeout(Duration::from_secs(5), provider.list_models(&cwd))
        .await
        .unwrap()
        .unwrap();
    assert!(models[0].is_default);
    assert_eq!(models[0].default_reasoning_effort.as_deref(), Some("quick"));
    assert!(models[1].reasoning_discovery_pending);
    assert!(provider.descriptor().capabilities.reasoning_effort);
    let models = timeout(
        Duration::from_secs(5),
        provider.models_for_selection(&cwd, "smart"),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(models[1].reasoning_efforts[1].label(), "Deep thinking");
    assert_eq!(
        models[1].default_reasoning_effort.as_deref(),
        Some("balanced")
    );

    let spec = TurnSpec {
        model: Some("smart"),
        effort: Some("deep"),
        interaction_mode: InteractionMode::Plan,
        ..TurnSpec::new("hi")
    };
    let thread = ThreadId::new();
    let events = run_turn_on(&provider, spec, thread.clone()).await;
    assert_eq!(
        assistant_text(&events),
        "acp mock: hi [model=smart] [mode=plan] [effort=deep]"
    );
    let reset = TurnSpec {
        model: Some("smart"),
        ..TurnSpec::new("reset")
    };
    let events = run_turn_on(&provider, reset, thread).await;
    assert_eq!(
        assistant_text(&events),
        "acp mock: reset [model=smart] [effort=balanced]"
    );
}

#[tokio::test]
async fn session_is_reused_across_turns_on_the_same_thread() {
    let provider = provider();
    let thread_id = ThreadId::new();
    let spec = TurnSpec {
        model: Some("smart"),
        ..TurnSpec::new("first")
    };
    run_turn_on(&provider, spec, thread_id.clone()).await;
    let events = run_turn_on(&provider, TurnSpec::new("second"), thread_id).await;
    assert_eq!(assistant_text(&events), "acp mock: second [model=smart]");
}

#[tokio::test]
async fn interrupt_cancels_the_running_turn() {
    let provider = Arc::new(provider());
    let thread_id = ThreadId::new();
    let spec = TurnSpec::new("wait for cancel");
    let turn_request = request(&spec, thread_id.clone());
    let run_id = turn_request.run.id.clone();
    let (events, mut rx) = mpsc::channel(64);
    let turn = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn_request, events).await }
    });

    timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if matches!(event, ProviderEvent::AssistantDelta { .. }) {
                return;
            }
        }
        panic!("turn ended before streaming");
    })
    .await
    .unwrap();
    provider
        .interrupt_turn(thread_id, run_id)
        .await
        .expect("interrupt failed");

    let status = timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if let ProviderEvent::TurnFinished { status, .. } = event {
                return status;
            }
        }
        panic!("turn never finished");
    })
    .await
    .unwrap();
    assert_eq!(status, TerminalRunStatus::Interrupted);
    turn.await.unwrap().unwrap();
}

#[tokio::test]
async fn interrupt_while_awaiting_approval_cancels_the_permission() {
    let provider = Arc::new(provider());
    let thread_id = ThreadId::new();
    let spec = TurnSpec {
        runtime_mode: RuntimeMode::ApprovalRequired,
        ..TurnSpec::new("needs permission")
    };
    let mut turn_request = request(&spec, thread_id.clone());
    turn_request.permission_handler = Arc::new(NeverAnswers);
    let run_id = turn_request.run.id.clone();
    let (events, mut rx) = mpsc::channel(64);
    let turn = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn_request, events).await }
    });
    timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if matches!(event, ProviderEvent::PermissionRequested { .. }) {
                return;
            }
        }
    })
    .await
    .unwrap();
    provider.interrupt_turn(thread_id, run_id).await.unwrap();
    let status = timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if let ProviderEvent::TurnFinished { status, .. } = event {
                return status;
            }
        }
        panic!("turn never finished");
    })
    .await
    .unwrap();
    assert_eq!(status, TerminalRunStatus::Interrupted);
    turn.await.unwrap().unwrap();
}

#[tokio::test]
async fn missing_agent_binary_reports_program_name() {
    let provider = AcpProvider::new(AcpProviderConfig {
        instance_id: "ghost".to_owned(),
        display_name: "Ghost".to_owned(),
        program: "/nonexistent/meridian-agent".to_owned(),
        args: vec![],
        env: vec![],
        mcp_servers: serde_json::json!([]),
    });
    let (events, _rx) = mpsc::channel(8);
    let error = provider
        .start_turn(request(&TurnSpec::new("hi"), ThreadId::new()), events)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("/nonexistent/meridian-agent"));
}

#[tokio::test]
async fn list_models_probes_the_agent_and_updates_capabilities() {
    let provider = provider();
    assert!(!provider.descriptor().capabilities.model_selection);
    let models = provider
        .list_models(&std::env::temp_dir().display().to_string())
        .await
        .unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| (model.id.as_str(), model.name.as_str()))
            .collect::<Vec<_>>(),
        vec![("fast", "Fast"), ("smart", "Smart")]
    );
    let descriptor = provider.descriptor();
    assert_eq!(descriptor.display_name, "ACP mock");
    assert!(descriptor.capabilities.model_selection);
    assert!(descriptor.capabilities.plan_mode);
}

fn steering_provider(native: bool) -> AcpProvider {
    AcpProvider::new(AcpProviderConfig {
        env: native
            .then(|| ("MOCK_STEERING".to_owned(), "1".to_owned()))
            .into_iter()
            .collect(),
        ..provider_config()
    })
}

fn provider_config() -> AcpProviderConfig {
    AcpProviderConfig {
        instance_id: "acp-mock".to_owned(),
        display_name: "ACP mock".to_owned(),
        program: env!("CARGO_BIN_EXE_acp_mock_agent").to_owned(),
        args: vec![],
        env: vec![],
        mcp_servers: serde_json::json!([]),
    }
}

fn steer_message(turn: &ProviderTurnRequest, text: &str) -> Message {
    Message {
        id: MessageId::new(),
        text: text.to_owned(),
        ..turn.prompt.clone()
    }
}

/// Collects events up to and including the first one that matches.
async fn events_until(
    rx: &mut mpsc::Receiver<ProviderEvent>,
    done: impl Fn(&ProviderEvent) -> bool,
) -> Vec<ProviderEvent> {
    timeout(Duration::from_secs(10), async {
        let mut seen = vec![];
        while let Some(event) = rx.recv().await {
            let stop = done(&event);
            seen.push(event);
            if stop {
                return seen;
            }
        }
        panic!("turn ended early: {seen:?}");
    })
    .await
    .expect("timed out waiting for the agent")
}

fn is_delta(event: &ProviderEvent) -> bool {
    matches!(event, ProviderEvent::AssistantDelta { .. })
}

fn is_finished(event: &ProviderEvent) -> bool {
    matches!(event, ProviderEvent::TurnFinished { .. })
}

fn message_ids(events: &[ProviderEvent]) -> Vec<MessageId> {
    let mut ids = Vec::<MessageId>::new();
    for event in events {
        if let ProviderEvent::AssistantDelta { message_id, .. } = event
            && ids.last() != Some(message_id)
        {
            ids.push(message_id.clone());
        }
    }
    ids
}

#[test]
fn every_acp_agent_offers_steering() {
    for native in [false, true] {
        assert!(steering_provider(native).descriptor().capabilities.steer);
    }
}

#[tokio::test]
async fn agents_with_native_steering_take_the_message_into_the_running_turn() {
    let provider = Arc::new(steering_provider(true));
    let thread_id = ThreadId::new();
    let turn = request(&TurnSpec::new("wait"), thread_id.clone());
    let run_id = turn.run.id.clone();
    let message = steer_message(&turn, "change direction");
    let (events, mut rx) = mpsc::channel(64);
    let job = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn, events).await }
    });
    let mut seen = events_until(&mut rx, is_delta).await;

    assert_eq!(
        provider
            .steer_turn(&thread_id, &RunId::new(), &message, &[])
            .await
            .unwrap(),
        SteerDelivery::Unavailable,
        "a steer for another run must not reach this turn"
    );
    assert_eq!(
        provider
            .steer_turn(&thread_id, &run_id, &message, &[])
            .await
            .unwrap(),
        SteerDelivery::Accepted
    );
    seen.extend(events_until(&mut rx, is_finished).await);
    timeout(Duration::from_secs(10), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    assert_eq!(finished(&seen), Some(TerminalRunStatus::Completed));
    assert_eq!(assistant_text(&seen), "waitingsteered: change direction");
    assert_eq!(
        message_ids(&seen).len(),
        2,
        "the reply after the steer is its own message"
    );
    assert_eq!(
        provider
            .steer_turn(&thread_id, &run_id, &message, &[])
            .await
            .unwrap(),
        SteerDelivery::Unavailable,
        "a finished turn cannot be steered"
    );
}

#[tokio::test]
async fn native_steering_without_a_turn_to_join_leaves_the_message_queued() {
    // The mock only takes steers while it streams; awaiting approval it
    // answers `promptRequired`, as agents do with no turn to inject into.
    let provider = Arc::new(steering_provider(true));
    let thread_id = ThreadId::new();
    let spec = TurnSpec {
        runtime_mode: RuntimeMode::ApprovalRequired,
        ..TurnSpec::new("needs permission")
    };
    let mut turn = request(&spec, thread_id.clone());
    turn.permission_handler = Arc::new(NeverAnswers);
    let run_id = turn.run.id.clone();
    let message = steer_message(&turn, "too early");
    let (events, mut rx) = mpsc::channel(64);
    let job = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn, events).await }
    });
    events_until(&mut rx, |event| {
        matches!(event, ProviderEvent::PermissionRequested { .. })
    })
    .await;
    assert_eq!(
        provider
            .steer_turn(&thread_id, &run_id, &message, &[])
            .await
            .unwrap(),
        SteerDelivery::Unavailable
    );
    provider.interrupt_turn(thread_id, run_id).await.unwrap();
    let seen = events_until(&mut rx, is_finished).await;
    assert_eq!(finished(&seen), Some(TerminalRunStatus::Interrupted));
    job.await.unwrap().unwrap();
}

#[tokio::test]
async fn agents_without_native_steering_continue_the_same_run_with_the_message() {
    let provider = Arc::new(steering_provider(false));
    let thread_id = ThreadId::new();
    let turn = request(&TurnSpec::new("wait with tool"), thread_id.clone());
    let run_id = turn.run.id.clone();
    let message = steer_message(&turn, "change direction");
    let (events, mut rx) = mpsc::channel(256);
    let job = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn, events).await }
    });
    let mut seen = events_until(&mut rx, is_delta).await;
    assert_eq!(
        timeout(
            Duration::from_secs(10),
            provider.steer_turn(&thread_id, &run_id, &message, &[])
        )
        .await
        .unwrap()
        .unwrap(),
        SteerDelivery::Accepted
    );
    seen.extend(events_until(&mut rx, is_finished).await);
    timeout(Duration::from_secs(10), job)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    // The cancel made for the steer is not the run's outcome.
    assert_eq!(finished(&seen), Some(TerminalRunStatus::Completed));
    assert_eq!(
        seen.iter()
            .filter(|event| matches!(event, ProviderEvent::TurnStarted { .. }))
            .count(),
        1
    );
    assert_eq!(assistant_text(&seen), "waitingacp mock: change direction");
    assert_eq!(message_ids(&seen).len(), 2);
    // The command the cancel stopped is closed; the agent may reuse its id.
    let tools = seen
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::TurnItemUpdate {
                kind: TurnItemKind::ToolCall,
                item_id,
                status,
                ..
            } => Some((item_id.clone(), status.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    let stopped = &tools[0].0;
    assert_eq!(
        tools.iter().rfind(|(id, _)| id == stopped).unwrap().1,
        TurnItemStatus::Cancelled
    );
    let resumed = tools.iter().find(|(id, _)| id != stopped).unwrap();
    assert_eq!(
        tools.iter().rfind(|(id, _)| *id == resumed.0).unwrap().1,
        TurnItemStatus::Completed
    );
}

#[tokio::test]
async fn steering_never_cancels_a_question_the_user_is_answering() {
    let provider = Arc::new(steering_provider(false));
    let thread_id = ThreadId::new();
    let spec = TurnSpec {
        runtime_mode: RuntimeMode::ApprovalRequired,
        ..TurnSpec::new("needs permission")
    };
    let mut turn = request(&spec, thread_id.clone());
    turn.permission_handler = Arc::new(NeverAnswers);
    let run_id = turn.run.id.clone();
    let message = steer_message(&turn, "while approving");
    let (events, mut rx) = mpsc::channel(64);
    let job = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn, events).await }
    });
    events_until(&mut rx, |event| {
        matches!(event, ProviderEvent::PermissionRequested { .. })
    })
    .await;
    assert_eq!(
        provider
            .steer_turn(&thread_id, &run_id, &message, &[])
            .await
            .unwrap(),
        SteerDelivery::Unavailable
    );
    provider.interrupt_turn(thread_id, run_id).await.unwrap();
    let seen = events_until(&mut rx, is_finished).await;
    assert_eq!(finished(&seen), Some(TerminalRunStatus::Interrupted));
    job.await.unwrap().unwrap();
}

#[tokio::test]
async fn acp_title_generation_uses_an_isolated_plan_mode_session() {
    let provider = provider();
    // A normal turn discovers and remembers the agent's modes, just as the
    // runtime does before it schedules a title job.
    run_turn(&provider, TurnSpec::new("seed the session")).await;
    assert!(provider.descriptor().capabilities.isolated_prompts);

    let seed = request(&TurnSpec::new("title seed"), ThreadId::new());
    let result = timeout(
        Duration::from_secs(10),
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

/// An agent that reports its models only after the `session/new` reply, as
/// Kiro CLI 3.9.0 does, in two updates whose first is not the final default.
fn late_config_provider() -> AcpProvider {
    AcpProvider::new(AcpProviderConfig {
        env: vec![("MOCK_LATE_CONFIG".to_owned(), "1".to_owned())],
        ..provider_config()
    })
}

#[tokio::test]
async fn models_reported_after_the_session_reply_reach_the_picker() {
    let provider = late_config_provider();
    let cwd = std::env::temp_dir().display().to_string();
    let models = timeout(Duration::from_secs(30), provider.list_models(&cwd))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| (model.id.as_str(), model.is_default))
            .collect::<Vec<_>>(),
        [("fast", false), ("smart", true)],
        "the last report before the session settles is the default"
    );
    assert_eq!(
        models[1].default_reasoning_effort.as_deref(),
        Some("balanced")
    );
    assert_eq!(models[1].reasoning_efforts.len(), 2);
    let capabilities = provider.descriptor().capabilities;
    assert!(capabilities.model_selection);
    assert!(capabilities.reasoning_effort);
    assert!(capabilities.plan_mode);

    let models = timeout(
        Duration::from_secs(30),
        provider.models_for_selection(&cwd, "fast"),
    )
    .await
    .unwrap()
    .unwrap();
    let fast = models.iter().find(|model| model.id == "fast").unwrap();
    assert_eq!(fast.default_reasoning_effort.as_deref(), Some("quick"));
    assert_eq!(fast.reasoning_efforts[1].label(), "Extra thinking");
}

#[tokio::test]
async fn a_turn_selects_a_model_the_agent_reports_after_the_session_reply() {
    let provider = late_config_provider();
    let thread = ThreadId::new();
    let spec = TurnSpec {
        model: Some("fast"),
        effort: Some("extra"),
        ..TurnSpec::new("hi")
    };
    let events = run_turn_on(&provider, spec, thread.clone()).await;
    assert_eq!(
        assistant_text(&events),
        "acp mock: hi [model=fast] [effort=extra]"
    );
    // With no model asked for, the thread returns to the agent's default,
    // not the model it reported first. The switch puts the agent on that
    // model's default level, so no level is sent.
    let events = run_turn_on(&provider, TurnSpec::new("back"), thread).await;
    assert_eq!(assistant_text(&events), "acp mock: back [model=smart]");
}

#[tokio::test]
async fn a_model_the_agent_does_not_offer_fails_the_turn_instead_of_being_ignored() {
    let provider = late_config_provider();
    let spec = TurnSpec {
        model: Some("retired"),
        ..TurnSpec::new("hi")
    };
    let (tx, _rx) = mpsc::channel(64);
    let error = timeout(
        Duration::from_secs(30),
        provider.start_turn(request(&spec, ThreadId::new()), tx),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("does not offer the model retired"),
        "{error}"
    );
}

#[tokio::test]
async fn a_model_list_change_mid_session_reaches_clients() {
    let provider = Arc::new(late_config_provider());
    let mut registry = meridian_provider::ProviderRegistry::default();
    registry.register(provider.clone());
    let cwd = std::env::temp_dir().display().to_string();
    timeout(Duration::from_secs(30), provider.list_models(&cwd))
        .await
        .unwrap()
        .unwrap();
    let mut changes = registry.subscribe_changes();

    let events = run_turn(&provider, TurnSpec::new("add model")).await;
    assert_eq!(finished(&events), Some(TerminalRunStatus::Completed));
    let changed = timeout(Duration::from_secs(5), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(changed, "acp-mock");
    let models = provider.list_models(&cwd).await.unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["fast", "smart", "huge"]
    );
    assert!(
        models[1].is_default,
        "a session's chosen model is not the default"
    );
}

#[tokio::test]
async fn title_generation_finds_a_late_reported_plan_mode_and_model() {
    let provider = late_config_provider();
    let cwd = std::env::temp_dir().display().to_string();
    provider.list_models(&cwd).await.unwrap();
    let turn = request(
        &TurnSpec {
            model: Some("fast"),
            ..TurnSpec::new("hi")
        },
        ThreadId::new(),
    );
    let title = timeout(
        Duration::from_secs(30),
        provider.answer_isolated_prompt(IsolatedPrompt {
            thread: turn.thread,
            prompt: "Create a concise title for: hi".to_owned(),
            limit: meridian_provider::OutputLimit::Line,
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        title.as_deref(),
        Some("Mock conversation title [mode=plan]")
    );
}

#[tokio::test]
async fn launch_errors_distinguish_a_missing_agent_from_an_invalid_folder() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("absent-agent").display().to_string();
    let provider = AcpProvider::new(AcpProviderConfig {
        program: program.clone(),
        ..provider_config()
    });
    let error = provider
        .list_models(dir.path().to_str().unwrap())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Runtime(message) if message.contains(&program)));

    let file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    let provider = AcpProvider::new(provider_config());
    for path in [file.path().to_owned(), file.path().join("child")] {
        let cwd = path.to_str().unwrap();
        let error = provider.list_models(cwd).await.unwrap_err();
        assert!(
            matches!(error, ProviderError::Workspace(message) if message.contains(cwd) && message.contains("folder"))
        );
    }
}

#[tokio::test]
async fn a_thread_that_asks_first_moves_an_agent_that_decides_for_itself() {
    let mut config = provider_config();
    config.env = vec![("MOCK_AUTO_MODE".to_owned(), "1".to_owned())];
    let provider = AcpProvider::new(config);
    let thread_id = ThreadId::new();
    // One session, as the thread's access is changed between turns.
    for (access, reply) in [
        (RuntimeMode::FullAccess, "acp mock: hi [mode=auto]"),
        (RuntimeMode::ApprovalRequired, "acp mock: hi"),
        (RuntimeMode::Auto, "acp mock: hi [mode=auto]"),
        (RuntimeMode::AutoAcceptEdits, "acp mock: hi"),
    ] {
        let spec = TurnSpec {
            runtime_mode: access.clone(),
            ..TurnSpec::new("hi")
        };
        let events = run_turn_on(&provider, spec, thread_id.clone()).await;
        assert_eq!(assistant_text(&events), reply, "{access:?}");
    }
}

#[tokio::test]
async fn a_turn_that_cannot_make_the_agent_ask_does_not_run() {
    let mut config = provider_config();
    config.env = ["MOCK_AUTO_MODE", "MOCK_SET_MODE_FAILS"]
        .map(|name| (name.to_owned(), "1".to_owned()))
        .into();
    let spec = TurnSpec {
        runtime_mode: RuntimeMode::ApprovalRequired,
        ..TurnSpec::new("hi")
    };
    let thread_id = ThreadId::new();
    let (events, mut received) = mpsc::channel(64);
    let request = request(&spec, thread_id);
    let error = AcpProvider::new(config)
        .start_turn(request, events)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("ask first"), "{error}");
    assert!(
        received.try_recv().is_err(),
        "nothing was sent to the agent"
    );
}

#[tokio::test]
async fn a_refused_mode_switch_does_not_stop_a_turn_that_asks_for_nothing() {
    let mut config = provider_config();
    config.env = vec![("MOCK_SET_MODE_FAILS".to_owned(), "1".to_owned())];
    let spec = TurnSpec {
        interaction_mode: InteractionMode::Plan,
        ..TurnSpec::new("hi")
    };
    let events = run_turn(&AcpProvider::new(config), spec).await;
    assert_eq!(assistant_text(&events), "acp mock: hi");
}

#[tokio::test]
async fn opencode_holds_back_only_the_tool_that_is_about_to_ask() {
    let tool = |call: &str, name: &str| {
        serde_json::json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "$SESSION",
            "update": {"sessionUpdate": "tool_call", "toolCallId": call, "name": name,
                       "title": call, "status": "pending"}}})
    };
    let answered = serde_json::json!(
        {"jsonrpc": "2.0", "id": "$PROMPT", "result": {"stopReason": "end_turn"}});
    let script = serde_json::json!([tool("make", "bash"), tool("ask", "question"), answered]);
    for (opencode, shown) in [(true, vec!["make"]), (false, vec!["make", "ask"])] {
        let mut config = provider_config();
        if opencode {
            config.env = vec![("MOCK_OPENCODE_QUESTIONS".to_owned(), "1".to_owned())];
        }
        let prompt = format!("script:{script}");
        let events = run_turn(&AcpProvider::new(config), TurnSpec::new(&prompt)).await;
        let mut titles: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::TurnItemUpdate {
                    title: Some(title), ..
                } => Some(title.as_str()),
                _ => None,
            })
            .collect();
        titles.dedup();
        assert_eq!(titles, shown, "OpenCode: {opencode}");
    }
}
