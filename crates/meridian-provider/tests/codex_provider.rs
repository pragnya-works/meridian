use async_trait::async_trait;
use chrono::Utc;
use meridian_core::domain::{
    ContextUsage, InteractionMode, Message, MessageRole, MessageStatus, ModelSelection,
    PermissionDecision, ProviderRequestKind, Run, RunStatus, RuntimeMode, Thread, TurnItemKind,
    TurnItemStatus,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::codex::{CodexConfig, CodexProvider};
use meridian_provider::{
    IsolatedPrompt, ModelOption, PermissionHandler, PermissionRequest, ProviderDriver,
    ProviderError, ProviderEvent, ProviderTurnRequest,
};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

const DEADLINE: Duration = Duration::from_secs(10);

#[derive(Debug)]
struct Recorded {
    decision: PermissionDecision,
    seen: Mutex<Vec<PermissionRequest>>,
}

#[async_trait]
impl PermissionHandler for Recorded {
    async fn request_permission(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, ProviderError> {
        self.seen.lock().unwrap().push(request);
        Ok(self.decision.clone())
    }
}

struct Spec<'a> {
    prompt: &'a str,
    runtime_mode: RuntimeMode,
    model: Option<&'a str>,
    effort: Option<&'a str>,
    decision: PermissionDecision,
}

impl<'a> Spec<'a> {
    fn new(prompt: &'a str) -> Self {
        Self {
            prompt,
            runtime_mode: RuntimeMode::FullAccess,
            model: None,
            effort: None,
            decision: PermissionDecision::Accept,
        }
    }
}

fn provider() -> CodexProvider {
    CodexProvider::new(CodexConfig {
        instance_id: "codex-mock".to_owned(),
        display_name: "Codex mock".to_owned(),
        program: env!("CARGO_BIN_EXE_codex_mock_server").to_owned(),
        args: vec![],
        env: vec![],
    })
}

fn request(spec: &Spec<'_>, thread_id: ThreadId, handler: Arc<Recorded>) -> ProviderTurnRequest {
    let now = Utc::now();
    let run_id = RunId::new();
    let message_id = MessageId::new();
    let mut options = std::collections::BTreeMap::new();
    if let Some(effort) = spec.effort {
        options.insert("effort".to_owned(), serde_json::json!(effort));
    }
    ProviderTurnRequest {
        thread: Thread {
            id: thread_id.clone(),
            project_id: ProjectId::new(),
            title: "Codex test".to_owned(),
            title_state: Default::default(),
            model_selection: ModelSelection {
                provider_instance_id: "codex-mock".to_owned(),
                model: spec.model.map(str::to_owned),
                options,
            },
            runtime_mode: spec.runtime_mode.clone(),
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
        workspace_root: std::env::temp_dir().display().to_string(),
        permission_handler: handler,
    }
}

struct Outcome {
    events: Vec<ProviderEvent>,
    permissions: Vec<PermissionRequest>,
}

async fn try_turn(
    provider: &CodexProvider,
    spec: Spec<'_>,
    thread_id: ThreadId,
) -> Result<Outcome, ProviderError> {
    let handler = Arc::new(Recorded {
        decision: spec.decision.clone(),
        seen: Mutex::default(),
    });
    let (events, mut rx) = mpsc::channel(512);
    let result = timeout(
        DEADLINE,
        provider.start_turn(request(&spec, thread_id, handler.clone()), events),
    )
    .await
    .expect("codex turn timed out");
    let mut collected = Vec::new();
    while let Ok(event) = rx.try_recv() {
        collected.push(event);
    }
    result.map(|()| Outcome {
        events: collected,
        permissions: handler.seen.lock().unwrap().clone(),
    })
}

async fn run_turn(provider: &CodexProvider, spec: Spec<'_>) -> Outcome {
    try_turn(provider, spec, ThreadId::new())
        .await
        .expect("codex turn failed")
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

fn finished(events: &[ProviderEvent]) -> (TerminalRunStatus, Option<String>) {
    events
        .iter()
        .find_map(|event| match event {
            ProviderEvent::TurnFinished { status, error, .. } => Some((*status, error.clone())),
            _ => None,
        })
        .expect("turn did not finish")
}

fn items(
    events: &[ProviderEvent],
    wanted: TurnItemKind,
) -> Vec<(TurnItemStatus, Option<String>, Option<String>, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::TurnItemUpdate {
                kind,
                status,
                title,
                text,
                append_text,
                ..
            } if *kind == wanted => {
                Some((status.clone(), title.clone(), text.clone(), *append_text))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn turn_streams_message_reasoning_plan_and_command() {
    let outcome = run_turn(&provider(), Spec::new("hello")).await;
    let events = &outcome.events;
    assert!(matches!(events[0], ProviderEvent::TurnStarted { .. }));
    assert_eq!(
        assistant_text(events),
        "codex mock: hello [approval=never sandbox=dangerFullAccess thread=thr-1]"
    );
    let timings = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::AssistantDelta { stream_timing, .. } => Some(*stream_timing),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [Some(first), None] = timings.as_slice() else {
        panic!("expected one timed delta and an untimed suffix from item/completed");
    };
    assert_eq!(first.elapsed_ms, 0);
    assert_eq!(first.first_chunk_bytes, first.streamed_bytes);
    assert_eq!(finished(events), (TerminalRunStatus::Completed, None));
    assert!(matches!(
        events.last(),
        Some(ProviderEvent::TurnFinished { .. })
    ));

    let reasoning = items(events, TurnItemKind::Reasoning);
    let streamed = reasoning
        .iter()
        .filter(|item| item.3)
        .filter_map(|item| item.2.clone())
        .collect::<String>();
    assert_eq!(streamed, "Planning\n\ncarefully");
    assert_eq!(
        reasoning.last().unwrap(),
        &(
            TurnItemStatus::Completed,
            None,
            Some("Planning\n\ncarefully".to_owned()),
            false
        )
    );

    let plan = items(events, TurnItemKind::Plan);
    assert_eq!(
        plan[0].2.as_deref(),
        Some("[x] Inspect workspace\n[~] Answer")
    );

    let commands = items(events, TurnItemKind::ToolCall);
    assert_eq!(commands.len(), 2);
    assert_eq!(commands[0].0, TurnItemStatus::Streaming);
    assert_eq!(commands[1].0, TurnItemStatus::Completed);
    assert_eq!(commands[1].1.as_deref(), Some("ls"));
    assert_eq!(commands[1].2.as_deref(), Some("Cargo.toml\n"));

    let usage = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::ContextUsage { usage, .. } => Some(*usage),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        usage,
        [ContextUsage::new(30_000, Some(258_400))],
        "the latest request sizes the context, not the thread total"
    );
}

#[tokio::test]
async fn runtime_modes_map_to_codex_policies() {
    let provider = provider();
    for (mode, expected) in [
        (
            RuntimeMode::ApprovalRequired,
            "approval=untrusted sandbox=readOnly",
        ),
        (
            RuntimeMode::AutoAcceptEdits,
            "approval=untrusted sandbox=workspaceWrite",
        ),
        (
            RuntimeMode::Auto,
            "approval=on-request sandbox=workspaceWrite",
        ),
    ] {
        let outcome = run_turn(
            &provider,
            Spec {
                runtime_mode: mode,
                ..Spec::new("hi")
            },
        )
        .await;
        let text = assistant_text(&outcome.events);
        assert!(text.contains(expected), "{text}");
    }
}

#[tokio::test]
async fn command_approval_is_surfaced_and_decisions_are_forwarded() {
    let provider = provider();
    for (decision, expected) in [
        (PermissionDecision::Accept, "decision=accept"),
        (
            PermissionDecision::AcceptForSession,
            "decision=acceptForSession",
        ),
        (PermissionDecision::Decline, "decision=decline"),
    ] {
        let outcome = run_turn(
            &provider,
            Spec {
                runtime_mode: RuntimeMode::ApprovalRequired,
                decision,
                ..Spec::new("approve")
            },
        )
        .await;
        assert!(assistant_text(&outcome.events).starts_with(expected));
        let permission = &outcome.permissions[0];
        assert_eq!(permission.kind, ProviderRequestKind::Command);
        assert_eq!(permission.prompt, "Run `rm -rf build`: cleans the build");
        assert!(outcome.events.iter().any(|event| matches!(
            event,
            ProviderEvent::PermissionRequested {
                kind: ProviderRequestKind::Command,
                ..
            }
        )));
    }
}

#[tokio::test]
async fn cancelling_an_approval_ends_the_turn_as_cancelled() {
    let outcome = run_turn(
        &provider(),
        Spec {
            runtime_mode: RuntimeMode::ApprovalRequired,
            decision: PermissionDecision::Cancel,
            ..Spec::new("approve")
        },
    )
    .await;
    assert_eq!(finished(&outcome.events).0, TerminalRunStatus::Cancelled);
    let commands = items(&outcome.events, TurnItemKind::ToolCall);
    assert_eq!(commands.last().unwrap().0, TurnItemStatus::Cancelled);
}

#[tokio::test]
async fn file_changes_carry_diffs_and_auto_accept_with_edit_mode() {
    let provider = provider();
    let asked = run_turn(
        &provider,
        Spec {
            runtime_mode: RuntimeMode::ApprovalRequired,
            ..Spec::new("patch")
        },
    )
    .await;
    let permission = &asked.permissions[0];
    assert_eq!(permission.kind, ProviderRequestKind::FileChange);
    assert_eq!(permission.prompt, "Apply changes to src/lib.rs");
    let payload = permission.payload.as_ref().unwrap();
    assert_eq!(payload["changes"][0]["diff"], "-a\n+b\n");
    assert_eq!(payload["changes"][0]["kind"], "update");

    let auto = run_turn(
        &provider,
        Spec {
            runtime_mode: RuntimeMode::AutoAcceptEdits,
            decision: PermissionDecision::Decline,
            ..Spec::new("patch")
        },
    )
    .await;
    assert!(auto.permissions.is_empty());
    assert!(assistant_text(&auto.events).starts_with("decision=accept"));
}

#[tokio::test]
async fn steer_uses_the_native_turn_precondition_and_handles_completion_races() {
    use meridian_core::domain::Attachment;
    use meridian_provider::{ProviderAttachment, SteerDelivery};

    let provider = Arc::new(provider());
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("chart image.png");
    let png = b"\x89PNG\r\n\x1a\n";
    std::fs::write(&path, png).unwrap();
    let image = ProviderAttachment {
        metadata: Attachment {
            name: "chart image.png".into(),
            size: png.len(),
            media_type: "image/png".into(),
            sha256: String::new(),
        },
        path,
    };
    for (text, expected) in [
        ("change direction", SteerDelivery::Accepted),
        ("too late", SteerDelivery::Unavailable),
    ] {
        let thread_id = ThreadId::new();
        let mut turn = request(
            &Spec::new("wait"),
            thread_id.clone(),
            Arc::new(Recorded {
                decision: PermissionDecision::Accept,
                seen: Mutex::default(),
            }),
        );
        let attachments = if expected == SteerDelivery::Accepted {
            vec![image.clone()]
        } else {
            vec![]
        };
        turn.attachments = attachments.clone();
        let run_id = turn.run.id.clone();
        let mut message = turn.prompt.clone();
        message.id = MessageId::new();
        message.text = text.to_owned();
        let (events, mut rx) = mpsc::channel(32);
        let job = tokio::spawn({
            let provider = provider.clone();
            async move { provider.start_turn(turn, events).await }
        });
        let started = timeout(DEADLINE, rx.recv()).await.unwrap().unwrap();
        assert!(matches!(started, ProviderEvent::TurnStarted { .. }));
        assert_eq!(
            provider
                .steer_turn(&thread_id, &RunId::new(), &message, &[])
                .await
                .unwrap(),
            SteerDelivery::Unavailable
        );
        assert_eq!(
            timeout(
                DEADLINE,
                provider.steer_turn(&thread_id, &run_id, &message, &attachments)
            )
            .await
            .unwrap()
            .unwrap(),
            expected
        );
        timeout(DEADLINE, job).await.unwrap().unwrap().unwrap();
        let mut observed = vec![];
        while let Ok(event) = rx.try_recv() {
            observed.push(event);
        }
        assert_eq!(finished(&observed).0, TerminalRunStatus::Completed);
        assert_eq!(
            assistant_text(&observed).contains("steered: change direction"),
            expected == SteerDelivery::Accepted
        );
    }
}

#[tokio::test]
async fn interrupt_stops_the_turn_and_settles_running_items() {
    let provider = Arc::new(provider());
    let thread_id = ThreadId::new();
    let handler = Arc::new(Recorded {
        decision: PermissionDecision::Accept,
        seen: Mutex::default(),
    });
    let turn = request(&Spec::new("wait"), thread_id.clone(), handler);
    let run_id = turn.run.id.clone();
    let (events, mut rx) = mpsc::channel(512);
    let task = tokio::spawn({
        let provider = provider.clone();
        async move { provider.start_turn(turn, events).await }
    });
    let mut collected = Vec::new();
    timeout(DEADLINE, async {
        while let Some(event) = rx.recv().await {
            let started_command = matches!(
                event,
                ProviderEvent::TurnItemUpdate {
                    kind: TurnItemKind::ToolCall,
                    ..
                }
            );
            collected.push(event);
            if started_command {
                break;
            }
        }
    })
    .await
    .expect("wait turn never streamed");
    provider
        .interrupt_turn(thread_id, run_id)
        .await
        .expect("interrupt failed");
    timeout(DEADLINE, task)
        .await
        .expect("interrupted turn did not finish")
        .unwrap()
        .unwrap();
    while let Ok(event) = rx.try_recv() {
        collected.push(event);
    }
    assert_eq!(assistant_text(&collected), "waiting");
    assert_eq!(finished(&collected).0, TerminalRunStatus::Interrupted);
    let commands = items(&collected, TurnItemKind::ToolCall);
    assert_eq!(commands.last().unwrap().0, TurnItemStatus::Cancelled);
}

#[tokio::test]
async fn failed_turns_report_the_final_error_not_retries() {
    let outcome = run_turn(&provider(), Spec::new("fail")).await;
    assert_eq!(
        finished(&outcome.events),
        (TerminalRunStatus::Failed, Some("model exploded".to_owned()))
    );
}

#[tokio::test]
async fn completion_before_the_turn_start_reply_is_not_lost() {
    let outcome = run_turn(&provider(), Spec::new("early")).await;
    assert_eq!(assistant_text(&outcome.events), "early bird");
    assert_eq!(finished(&outcome.events).0, TerminalRunStatus::Completed);
}

#[tokio::test]
async fn unsupported_server_requests_get_method_not_found() {
    let outcome = run_turn(&provider(), Spec::new("unknown")).await;
    assert_eq!(assistant_text(&outcome.events), "unknown rejected: -32601");
}

#[tokio::test]
async fn models_are_paginated_without_hidden_entries_and_selection_is_sent() {
    let provider = provider();
    let models = timeout(DEADLINE, provider.list_models("/tmp"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        models,
        vec![
            ModelOption {
                id: "gpt-fast".to_owned(),
                name: "GPT Fast".to_owned(),
                ..ModelOption::default()
            },
            ModelOption {
                id: "gpt-smart".to_owned(),
                name: "GPT Smart".to_owned(),
                description: "Deep work".to_owned(),
                reasoning_efforts: vec![
                    meridian_provider::ReasoningEffortOption {
                        name: None,
                        id: "low".to_owned(),
                        description: "Light reasoning".to_owned(),
                    },
                    meridian_provider::ReasoningEffortOption {
                        name: None,
                        id: "medium".to_owned(),
                        description: "Balanced reasoning".to_owned(),
                    },
                    meridian_provider::ReasoningEffortOption {
                        name: None,
                        id: "high".to_owned(),
                        description: "Deep reasoning".to_owned(),
                    },
                ],
                default_reasoning_effort: Some("medium".to_owned()),
                is_default: true,
                reasoning_discovery_pending: false,
            },
        ]
    );
    let outcome = run_turn(
        &provider,
        Spec {
            model: Some("gpt-smart"),
            effort: Some("high"),
            ..Spec::new("hi")
        },
    )
    .await;
    assert!(assistant_text(&outcome.events).contains("model=gpt-smart effort=high"));
}

#[tokio::test]
async fn threads_share_one_app_server_and_keep_their_codex_thread() {
    let provider = provider();
    let first = ThreadId::new();
    let second = ThreadId::new();
    let (a, b) = tokio::join!(
        try_turn(&provider, Spec::new("one"), first.clone()),
        try_turn(&provider, Spec::new("two"), second.clone()),
    );
    let a = assistant_text(&a.unwrap().events);
    let b = assistant_text(&b.unwrap().events);
    let thread_of = |text: &str| {
        text.rsplit("thread=")
            .next()
            .unwrap()
            .trim_end_matches(']')
            .to_owned()
    };
    assert_ne!(thread_of(&a), thread_of(&b));
    assert!(!a.contains("LEAK") && !b.contains("LEAK"));
    let again = try_turn(&provider, Spec::new("three"), first)
        .await
        .unwrap();
    assert_eq!(thread_of(&assistant_text(&again.events)), thread_of(&a));
}

#[tokio::test]
async fn crashed_app_server_is_restarted_and_the_thread_resumed() {
    let provider = provider();
    let thread_id = ThreadId::new();
    let error = try_turn(&provider, Spec::new("crash"), thread_id.clone())
        .await
        .err()
        .expect("crash should fail the turn");
    assert!(error.to_string().contains("app-server exited"), "{error}");
    let outcome = try_turn(&provider, Spec::new("after"), thread_id)
        .await
        .unwrap();
    let text = assistant_text(&outcome.events);
    assert!(text.contains("resumed thread=thr-1"), "{text}");
}

#[tokio::test]
async fn codex_title_generation_uses_a_hidden_read_only_thread() {
    let provider = provider();
    let handler = Arc::new(Recorded {
        decision: PermissionDecision::Accept,
        seen: Mutex::default(),
    });
    let seed = request(&Spec::new("title seed"), ThreadId::new(), handler);
    let result = timeout(
        DEADLINE,
        provider.answer_isolated_prompt(IsolatedPrompt {
            thread: seed.thread,
            prompt: "Create a concise title for this software-engineering conversation.".to_owned(),
            limit: meridian_provider::OutputLimit::Line,
        }),
    )
    .await
    .expect("codex title generation timed out")
    .expect("codex title generation failed");
    assert_eq!(
        result,
        Some(
            "codex title [approval=never sandbox=readOnly effort=low ephemeral thread=thr-1]"
                .to_owned()
        )
    );
}

#[tokio::test]
async fn codex_reads_native_quota_buckets_before_opening_a_thread() {
    use meridian_provider::usage::{AccountUsage, UsageReset};

    let provider = provider();
    let usage = timeout(DEADLINE, provider.account_usage()).await.unwrap();
    let AccountUsage::Reported(pools) = usage else {
        panic!("unexpected account usage {usage:?}");
    };
    let [plan, daily] = pools.as_slice() else {
        panic!("expected one plan and one daily pool, got {pools:?}");
    };
    let [short, weekly] = plan.meters.as_slice() else {
        panic!("expected both windows");
    };
    assert_eq!(short.window.as_deref(), Some("PT5H"));
    assert_eq!(short.used_percent.as_deref(), Some("33"));
    assert_eq!(weekly.window.as_deref(), Some("P7D"));
    assert_eq!(weekly.used_percent.as_deref(), Some("0"));
    assert_eq!(weekly.reset, Some(UsageReset::UnixSeconds(4102444800)));
    assert_eq!(daily.meters[0].window.as_deref(), Some("P1D"));
    assert_eq!(daily.meters[0].used_percent.as_deref(), Some("101"));
    assert!(daily.meters[0].reset.is_none());
}
