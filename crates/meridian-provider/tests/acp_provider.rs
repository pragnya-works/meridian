use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, Run, RunStatus,
    RuntimeMode, Thread,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::ProviderDriver;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::{ProviderEvent, ProviderTurnRequest};
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

fn request(prompt: &str, runtime_mode: RuntimeMode) -> ProviderTurnRequest {
    let now = Utc::now();
    let thread_id = ThreadId::new();
    let run_id = RunId::new();
    let message_id = MessageId::new();
    ProviderTurnRequest {
        thread: Thread {
            id: thread_id.clone(),
            project_id: ProjectId::new(),
            title: "ACP test".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "acp-mock".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            created_at: now,
            updated_at: now,
            archived_at: None,
            settled_at: None,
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
            run_id: Some(run_id.clone()),
            role: MessageRole::User,
            text: prompt.to_owned(),
            attachments: vec![],
            status: MessageStatus::Completed,
            created_at: now,
            updated_at: now,
        },
        workspace_root: "/tmp".to_owned(),
        permission_handler: std::sync::Arc::new(meridian_provider::AutoPermissionHandler),
    }
}

fn provider() -> AcpProvider {
    AcpProvider::new(AcpProviderConfig {
        instance_id: "acp-mock".to_owned(),
        program: env!("CARGO_BIN_EXE_acp_mock_agent").to_owned(),
        args: vec![],
        mcp_servers: serde_json::json!([]),
    })
}

async fn collect_turn(prompt: &str, runtime_mode: RuntimeMode) -> Vec<ProviderEvent> {
    let provider = provider();
    let (events, mut rx) = mpsc::channel(32);
    timeout(
        Duration::from_secs(10),
        provider.start_turn(request(prompt, runtime_mode), events),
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

#[tokio::test]
async fn acp_process_streams_agent_messages_and_completion() {
    let events = collect_turn("hello from acp", RuntimeMode::FullAccess).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderEvent::TurnStarted { .. }))
    );
    let text = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::AssistantDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>();
    assert_eq!(text, "acp mock: hello from acp");
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderEvent::TurnFinished {
            status: TerminalRunStatus::Completed,
            ..
        }
    )));
}

#[tokio::test]
async fn acp_permission_request_is_allowed_in_full_access_mode() {
    let events = collect_turn("needs permission", RuntimeMode::FullAccess).await;
    let text = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::AssistantDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>();
    assert_eq!(text, "acp mock: needs permission");
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderEvent::TurnFinished {
            status: TerminalRunStatus::Completed,
            ..
        }
    )));
}

#[tokio::test]
async fn acp_tool_call_updates_are_forwarded_as_turn_items() {
    let events = collect_turn("hello tools", RuntimeMode::FullAccess).await;
    let tool_events = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::TurnItemUpdate { status, title, .. } => {
                Some((status.clone(), title.clone()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(tool_events.len(), 2);
    assert_eq!(
        tool_events[0].0,
        meridian_core::domain::TurnItemStatus::Streaming
    );
    assert_eq!(
        tool_events[1].0,
        meridian_core::domain::TurnItemStatus::Completed
    );
    assert_eq!(tool_events[0].1.as_deref(), Some("Run shell command"));
}
