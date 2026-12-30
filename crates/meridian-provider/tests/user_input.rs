use async_trait::async_trait;
use chrono::Utc;
use meridian_core::domain::*;
use meridian_core::ids::*;
use meridian_core::orchestration::TerminalRunStatus;
use meridian_core::user_input::{
    Answer, AnswerText, Answers, InputStatus, QuestionForm, TextAnswer,
};
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::codex::{CodexConfig, CodexProvider};
use meridian_provider::{
    PermissionHandler, PermissionRequest, ProviderDriver, ProviderError, ProviderEvent,
    ProviderTurnRequest,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Duration, timeout};

#[derive(Default, Debug)]
struct Questions(Mutex<HashMap<RuntimeRequestId, oneshot::Sender<Option<Answers>>>>);

#[async_trait]
impl PermissionHandler for Questions {
    async fn request_permission(
        &self,
        _: PermissionRequest,
    ) -> Result<PermissionDecision, ProviderError> {
        panic!("questions must not use the approval path");
    }

    fn register_user_input(&self, id: &RuntimeRequestId) -> oneshot::Receiver<Option<Answers>> {
        let (tx, rx) = oneshot::channel();
        self.0.lock().unwrap().insert(id.clone(), tx);
        rx
    }

    fn abandon_user_input(&self, id: &RuntimeRequestId) {
        self.0.lock().unwrap().remove(id);
    }
}

fn provider(codex: bool, opencode: bool) -> Arc<dyn ProviderDriver> {
    if codex {
        Arc::new(CodexProvider::new(CodexConfig {
            instance_id: "fixture".into(),
            display_name: "Codex fixture".into(),
            program: env!("CARGO_BIN_EXE_codex_mock_server").into(),
            args: vec![],
            env: vec![],
        }))
    } else {
        Arc::new(AcpProvider::new(AcpProviderConfig {
            instance_id: "fixture".into(),
            display_name: "ACP fixture".into(),
            program: env!("CARGO_BIN_EXE_acp_mock_agent").into(),
            args: vec![],
            env: opencode
                .then(|| ("MOCK_OPENCODE_QUESTIONS".into(), "1".into()))
                .into_iter()
                .collect(),
            mcp_servers: serde_json::json!([]),
        }))
    }
}

fn request(questions: Arc<Questions>, prompt: &str) -> ProviderTurnRequest {
    let now = Utc::now();
    let thread_id = ThreadId::new();
    let run_id = RunId::new();
    let message_id = MessageId::new();
    ProviderTurnRequest {
        thread: Thread {
            id: thread_id.clone(),
            project_id: ProjectId::new(),
            title: "Test".into(),
            title_state: Default::default(),
            model_selection: ModelSelection {
                provider_instance_id: "fixture".into(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Plan,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            queue_paused: false,
            created_at: now,
            updated_at: now,
            archived_at: None,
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
            text: prompt.into(),
            attachments: vec![],
            status: MessageStatus::Completed,
            created_at: now,
            updated_at: now,
        },
        attachments: vec![],
        workspace_root: std::env::temp_dir().display().to_string(),
        permission_handler: questions,
        conversation: Default::default(),
        tool_servers: Vec::new(),
    }
}

async fn opened(events: &mut mpsc::Receiver<ProviderEvent>) -> (RuntimeRequestId, QuestionForm) {
    while let Some(event) = events.recv().await {
        if let ProviderEvent::PermissionRequested {
            request_id,
            kind,
            payload: Some(payload),
            ..
        } = event
        {
            assert_eq!(kind, ProviderRequestKind::UserInput);
            return (request_id, serde_json::from_value(payload).unwrap());
        }
    }
    panic!("provider ended without opening a question");
}

#[tokio::test]
async fn native_adapters_wait_for_and_encode_real_protocol_answers() {
    timeout(Duration::from_secs(60), async {
        for (codex, opencode) in [(true, false), (false, false), (false, true)] {
            let driver = provider(codex, opencode);
            let questions = Arc::new(Questions::default());
            let req = request(questions.clone(), "question");
            let thread_id = req.thread.id.clone();
            let (tx, mut events) = mpsc::channel(32);
            let provider = driver.clone();
            let turn = tokio::spawn(async move { provider.start_turn(req, tx).await });
            let (id, form) = opened(&mut events).await;
            assert_eq!(form.questions.len(), 2);
            assert_eq!(form.questions[0].multiple, !codex);
            assert_eq!(
                form.questions[1].text,
                if codex || opencode {
                    TextAnswer::Instead
                } else {
                    TextAnswer::Alongside
                }
            );
            let answers = [
                (
                    form.questions[0].id.clone(),
                    Answer {
                        choices: if codex { vec![1] } else { vec![0, 1] },
                        text: (!codex).then(|| AnswerText("Both in tests".into())),
                    },
                ),
                (
                    form.questions[1].id.clone(),
                    Answer {
                        choices: vec![],
                        text: Some(AnswerText(
                            if codex {
                                "Canary\nthen expand"
                            } else {
                                "Canary"
                            }
                            .into(),
                        )),
                    },
                ),
            ]
            .into_iter()
            .collect();
            questions
                .0
                .lock()
                .unwrap()
                .remove(&id)
                .unwrap()
                .send(Some(answers))
                .unwrap();
            let mut reply = String::new();
            let mut status = None;
            while let Some(event) = events.recv().await {
                match event {
                    ProviderEvent::AssistantDelta { text, .. } => reply.push_str(&text),
                    ProviderEvent::TurnItemUpdate { .. } if !codex => {
                        panic!("duplicate or echoed question tool output was persisted")
                    }
                    ProviderEvent::UserInputClosed {
                        request_id,
                        status: outcome,
                        ..
                    } => {
                        assert_eq!(request_id, id);
                        assert!(status.replace(outcome).is_none());
                    }
                    ProviderEvent::TurnFinished { status, .. } => {
                        assert_eq!(status, TerminalRunStatus::Completed)
                    }
                    _ => {}
                }
            }
            assert_eq!(status, Some(InputStatus::Sent));
            assert_eq!(reply, "Question answered correctly");
            assert!(questions.0.lock().unwrap().is_empty());
            turn.await.unwrap().unwrap();
            driver.close_thread(thread_id).await.unwrap();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn unanswered_questions_settle_on_timeout_withdrawal_or_interrupt() {
    timeout(Duration::from_secs(60), async {
        for (codex, prompt) in [(true, "question timeout"), (true, "question withdraw"), (false, "question")] {
            let driver = provider(codex, false);
            let questions = Arc::new(Questions::default());
            let req = request(questions.clone(), prompt);
            let thread_id = req.thread.id.clone();
            let run_id = req.run.id.clone();
            let (tx, mut events) = mpsc::channel(32);
            let provider = driver.clone();
            let turn = tokio::spawn(async move { provider.start_turn(req, tx).await });
            let (id, _) = opened(&mut events).await;
            if !codex {
                driver.interrupt_turn(thread_id.clone(), run_id.clone()).await.unwrap();
            }
            assert!(matches!(events.recv().await, Some(ProviderEvent::UserInputClosed { request_id, status: InputStatus::Closed, .. }) if request_id == id));
            assert!(questions.0.lock().unwrap().is_empty());
            if prompt.ends_with("withdraw") {
                driver.interrupt_turn(thread_id.clone(), run_id).await.unwrap();
            }
            while let Some(event) = events.recv().await {
                if let ProviderEvent::TurnFinished { status, .. } = event {
                    assert_eq!(status, if prompt.ends_with("timeout") { TerminalRunStatus::Completed } else { TerminalRunStatus::Interrupted });
                }
            }
            turn.await.unwrap().unwrap();
            driver.close_thread(thread_id).await.unwrap();
        }
    }).await.unwrap();
}

#[tokio::test]
async fn opencode_skip_and_unsupported_form_are_distinct() {
    timeout(Duration::from_secs(60), async {
        for unsupported in [false, true] {
            let driver = provider(false, true);
            let questions = Arc::new(Questions::default());
            let req = request(
                questions.clone(),
                if unsupported {
                    "question unsupported"
                } else {
                    "question"
                },
            );
            let thread_id = req.thread.id.clone();
            let (tx, mut events) = mpsc::channel(32);
            let provider = driver.clone();
            let turn = tokio::spawn(async move { provider.start_turn(req, tx).await });
            let id = if unsupported {
                None
            } else {
                let (id, _) = opened(&mut events).await;
                questions
                    .0
                    .lock()
                    .unwrap()
                    .remove(&id)
                    .unwrap()
                    .send(None)
                    .unwrap();
                Some(id)
            };
            let mut status = None;
            let mut diagnostic = false;
            let mut reply = String::new();
            while let Some(event) = events.recv().await {
                match event {
                    ProviderEvent::TurnItemUpdate {
                        kind: TurnItemKind::Error,
                        title,
                        ..
                    } => {
                        assert_eq!(title.as_deref(), Some("Agent question not shown"));
                        diagnostic = true;
                    }
                    ProviderEvent::UserInputClosed {
                        request_id,
                        status: outcome,
                        ..
                    } => {
                        assert_eq!(Some(request_id), id);
                        assert!(status.replace(outcome).is_none());
                    }
                    ProviderEvent::PermissionRequested { .. }
                    | ProviderEvent::TurnItemUpdate { .. } => {
                        panic!("unexpected question or tool card");
                    }
                    ProviderEvent::AssistantDelta { text, .. } => reply.push_str(&text),
                    _ => {}
                }
            }
            assert_eq!(reply, "Question skipped");
            assert_eq!(
                status,
                if unsupported {
                    None
                } else {
                    Some(InputStatus::Skipped)
                }
            );
            assert_eq!(diagnostic, unsupported);
            assert!(questions.0.lock().unwrap().is_empty());
            turn.await.unwrap().unwrap();
            driver.close_thread(thread_id).await.unwrap();
        }
    })
    .await
    .unwrap();
}
