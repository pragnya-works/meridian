use async_trait::async_trait;
use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, PermissionDecision, Run,
    RunStatus, RuntimeMode, Thread,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_core::user_input::{Answer, Answers};
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::{
    PermissionHandler, PermissionRequest, ProviderDriver, ProviderError, ProviderEvent,
    ProviderTurnRequest,
};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Duration, timeout};

pub const DEADLINE: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
pub struct Recorder {
    pub asked: Mutex<Vec<PermissionRequest>>,
    pub decision: Mutex<Option<PermissionDecision>>,
    answers: Mutex<Vec<Option<Answers>>>,
    unanswered: Mutex<Vec<oneshot::Sender<Option<Answers>>>>,
}

impl Recorder {
    pub fn deciding(decision: PermissionDecision) -> Arc<Self> {
        let recorder = Self::default();
        *recorder.decision.lock().expect("decision") = Some(decision);
        Arc::new(recorder)
    }

    pub fn answering(answers: Option<Answers>) -> Arc<Self> {
        let recorder = Self::default();
        recorder.answers.lock().expect("answers").push(answers);
        Arc::new(recorder)
    }

    pub fn asks(&self) -> usize {
        self.asked.lock().expect("asked").len()
    }
}

#[async_trait]
impl PermissionHandler for Recorder {
    async fn request_permission(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, ProviderError> {
        self.asked.lock().expect("asked").push(request);
        let decision = self.decision.lock().expect("decision").clone();
        Ok(decision.unwrap_or(PermissionDecision::Accept))
    }

    fn register_user_input(&self, _id: &RuntimeRequestId) -> oneshot::Receiver<Option<Answers>> {
        let (sender, receiver) = oneshot::channel();
        match self.answers.lock().expect("answers").pop() {
            Some(answers) => {
                sender.send(answers).ok();
            }
            None => self.unanswered.lock().expect("unanswered").push(sender),
        }
        receiver
    }
}

pub fn answers(entries: &[(&str, &[usize], Option<&str>)]) -> Answers {
    entries
        .iter()
        .map(|(id, choices, text)| {
            let answer: Answer = serde_json::from_value(serde_json::json!({
                "choices": choices,
                "text": text,
            }))
            .expect("answer");
            ((*id).to_owned(), answer)
        })
        .collect()
}

pub struct Agent {
    pub provider: Arc<AcpProvider>,
    pub thread: ThreadId,
    pub workspace: tempfile::TempDir,
    log: PathBuf,
}

impl Agent {
    pub fn new() -> Self {
        Self::with_env(&[])
    }

    pub fn with_env(extra: &[(&str, &str)]) -> Self {
        let workspace = tempfile::tempdir().expect("workspace");
        let log = workspace.path().join("agent.jsonl");
        let mut env = vec![("MOCK_GROK_LOG".to_owned(), log.display().to_string())];
        env.extend(
            extra
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
        );
        let program = env!("CARGO_BIN_EXE_grok_mock_agent").to_owned();
        let provider = Self::provider(program, &[], env);
        Self {
            provider: Arc::new(provider),
            thread: ThreadId::new(),
            workspace,
            log,
        }
    }

    pub fn provider(program: String, args: &[&str], env: Vec<(String, String)>) -> AcpProvider {
        AcpProvider::new(AcpProviderConfig {
            instance_id: "grok".to_owned(),
            display_name: "Grok Build".to_owned(),
            program,
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            env,
            mcp_servers: serde_json::json!([]),
        })
    }

    pub fn on(provider: AcpProvider, workspace: tempfile::TempDir) -> Self {
        Self {
            provider: Arc::new(provider),
            thread: ThreadId::new(),
            log: workspace.path().join("agent.jsonl"),
            workspace,
        }
    }

    pub fn received(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    pub fn methods(&self) -> Vec<String> {
        self.received()
            .iter()
            .filter_map(|message| message["method"].as_str().map(str::to_owned))
            .collect()
    }

    pub fn request(
        &self,
        prompt: &str,
        runtime_mode: RuntimeMode,
        interaction_mode: InteractionMode,
        handler: Arc<Recorder>,
    ) -> ProviderTurnRequest {
        let now = Utc::now();
        let run_id = RunId::new();
        let message_id = MessageId::new();
        ProviderTurnRequest {
            thread: Thread {
                id: self.thread.clone(),
                project_id: ProjectId::new(),
                title: "Grok test".to_owned(),
                title_state: Default::default(),
                model_selection: ModelSelection {
                    provider_instance_id: "grok".to_owned(),
                    model: None,
                    options: Default::default(),
                },
                runtime_mode,
                interaction_mode,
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
                thread_id: self.thread.clone(),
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
                thread_id: self.thread.clone(),
                run_id: Some(run_id),
                role: MessageRole::User,
                text: prompt.to_owned(),
                attachments: vec![],
                status: MessageStatus::Completed,
                created_at: now,
                updated_at: now,
            },
            attachments: vec![],
            workspace_root: self.workspace.path().display().to_string(),
            permission_handler: handler,
            conversation: Default::default(),
            tool_servers: Vec::new(),
        }
    }

    pub async fn run(&self, request: ProviderTurnRequest) -> Vec<ProviderEvent> {
        let (events, mut received) = mpsc::channel(1024);
        timeout(DEADLINE, self.provider.start_turn(request, events))
            .await
            .expect("turn timed out")
            .expect("turn failed");
        let mut collected = Vec::new();
        while let Ok(event) = received.try_recv() {
            collected.push(event);
        }
        collected
    }

    pub async fn ask(
        &self,
        prompt: &str,
        mode: RuntimeMode,
        handler: &Arc<Recorder>,
    ) -> Vec<ProviderEvent> {
        let request = self.request(prompt, mode, InteractionMode::Default, handler.clone());
        self.run(request).await
    }
}

pub fn text(events: &[ProviderEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::AssistantDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

pub fn outcome(events: &[ProviderEvent]) -> Option<(TerminalRunStatus, Option<String>)> {
    events.iter().find_map(|event| match event {
        ProviderEvent::TurnFinished { status, error, .. } => Some((*status, error.clone())),
        _ => None,
    })
}

pub async fn until<T>(
    events: &mut mpsc::Receiver<ProviderEvent>,
    seen: &mut Vec<ProviderEvent>,
    mut find: impl FnMut(&ProviderEvent) -> Option<T>,
) -> T {
    timeout(DEADLINE, async {
        loop {
            let event = events.recv().await.expect("the turn ended early");
            let found = find(&event);
            seen.push(event);
            if let Some(found) = found {
                return found;
            }
        }
    })
    .await
    .expect("the event never came")
}
