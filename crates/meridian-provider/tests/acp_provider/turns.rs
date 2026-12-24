use super::{TurnSpec, assistant_text, finished, provider, run_turn};
use meridian_core::domain::{
    PermissionDecision, ProviderRequestKind, RuntimeMode, TurnItemKind, TurnItemStatus,
};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::ProviderEvent;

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
