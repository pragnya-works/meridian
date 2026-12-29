#[path = "codex_provider/sessions.rs"]
mod sessions;
#[path = "codex_provider/turns.rs"]
mod turns;

use async_trait::async_trait;
use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, PermissionDecision, Run,
    RunStatus, RuntimeMode, Thread, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::codex::{CodexConfig, CodexProvider};
use meridian_provider::{
    PermissionHandler, PermissionRequest, ProviderDriver, ProviderError, ProviderEvent,
    ProviderTurnRequest,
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
        workspace_root: std::env::temp_dir().display().to_string(),
        permission_handler: handler,
        conversation: Default::default(),
        tool_servers: Vec::new(),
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
