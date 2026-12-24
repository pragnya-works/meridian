use super::endpoint::{Endpoint, endpoint};
use super::settings::Settings;
use super::{EDITED_MODEL, EDITED_NAME, Events, FILE_CONTENTS, MODEL, REPLY, create_project, open};
use axum::Router;
use axum::routing::post;
use meridian_core::domain::{
    InteractionMode, MessageRole, ModelSelection, PermissionDecision, RunStatus, RuntimeMode,
};
use meridian_core::ids::{MessageId, ThreadId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
use meridian_server::custom_models::{
    CustomModelInput, CustomModelSettings, CustomReasoning, ModelProtocol,
};
use meridian_server::{CreateThreadInput, DispatchMessageInput, Runtime, UpdateThreadInput};
use meridian_store::Store;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

pub(super) struct Efforts {
    pub(super) first: &'static str,
    budgets: Vec<u32>,
    pub(super) next: &'static str,
    new_reasoning: Value,
}

impl Efforts {
    fn of(protocol: ModelProtocol) -> Self {
        match protocol {
            ModelProtocol::OpenAi => Self {
                first: "vendor_deep",
                budgets: vec![],
                next: "vendor_fast",
                new_reasoning: json!({"effort": ["vendor_fast"]}),
            },
            ModelProtocol::Anthropic => Self {
                first: "high",
                budgets: vec![2048],
                next: "budget-2048",
                new_reasoning: json!({"budgets": [2048]}),
            },
        }
    }
}

pub(super) struct Session {
    pub(super) data: tempfile::TempDir,
    pub(super) workspace: PathBuf,
    pub(super) output: PathBuf,
    pub(super) state: Arc<Endpoint>,
    upstream_address: std::net::SocketAddr,
    pub(super) upstream: JoinHandle<std::io::Result<()>>,
    pub(super) custom: CustomModelInput,
    pub(super) efforts: Efforts,
}

impl Session {
    pub(super) async fn start(protocol: ModelProtocol) -> Self {
        let data = tempfile::tempdir().unwrap();
        let workspace = data.path().join("workspace");
        tokio::fs::create_dir(&workspace).await.unwrap();
        let file = workspace.join("example.txt");
        let output = workspace.join("written.txt");
        tokio::fs::write(&file, FILE_CONTENTS).await.unwrap();
        let state = Arc::new(Endpoint {
            protocol,
            key: Uuid::new_v4().to_string(),
            edited_key: Uuid::new_v4().to_string(),
            file: file.to_string_lossy().into_owned(),
            output: output.to_string_lossy().into_owned(),
            calls: AtomicUsize::new(0),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let upstream_address = listener.local_addr().unwrap();
        let upstream = tokio::spawn(
            axum::serve(
                listener,
                Router::new()
                    .route("/{*operation}", post(endpoint))
                    .with_state(state.clone()),
            )
            .into_future(),
        );
        let efforts = Efforts::of(protocol);
        let custom = CustomModelInput {
            id: "private-coder".into(),
            settings: CustomModelSettings {
                name: "Private Coder".into(),
                model: MODEL.into(),
                anthropic_bearer: false,
                protocol,
                context_tokens: 32768,
                output_tokens: 4096,
                endpoint: format!("http://{upstream_address}/gateway/v1"),
                reasoning: CustomReasoning {
                    effort: vec![efforts.first.into()],
                    budgets: efforts.budgets.clone(),
                },
            },
            api_key: state.key.clone(),
        };
        Self {
            data,
            workspace,
            output,
            state,
            upstream_address,
            upstream,
            custom,
            efforts,
        }
    }

    pub(super) fn calls(&self) -> usize {
        self.state.calls.load(Ordering::SeqCst)
    }

    fn edited_endpoint(&self) -> String {
        format!("http://{}/edited/v1", self.upstream_address)
    }

    fn edit(&self, reasoning: Value, api_key: Value) -> Value {
        json!({
            "id": self.custom.id, "name": EDITED_NAME, "model": EDITED_MODEL,
            "endpoint": self.edited_endpoint(), "protocol": self.state.protocol,
            "context_tokens": 32768, "output_tokens": 4096,
            "reasoning": reasoning, "api_key": api_key,
        })
    }

    pub(super) async fn add_and_restart(&self) -> Runtime {
        let store = Store::open_in_memory().await.unwrap();
        let runtime = open(store.clone(), self.data.path()).await;
        assert_eq!(
            runtime.add_custom_model(self.custom.clone()).await.unwrap(),
            self.custom.id
        );
        assert!(runtime.add_custom_model(self.custom.clone()).await.is_err());
        drop(runtime);
        open(store, self.data.path()).await
    }

    pub(super) async fn assert_offered(&self, runtime: &Runtime) -> String {
        let provider = runtime
            .providers()
            .into_iter()
            .find(|provider| provider.instance_id == self.custom.id)
            .unwrap();
        assert!(provider.capabilities.approvals);
        let models = runtime
            .provider_models(&self.custom.id, self.workspace.to_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].name, self.custom.settings.name);
        let mut expected_choices = vec![self.efforts.first, "default"];
        if self.state.protocol == ModelProtocol::Anthropic {
            expected_choices.push("budget-2048");
        }
        let mut choices: Vec<_> = models[0]
            .reasoning_efforts
            .iter()
            .map(|effort| effort.id.as_str())
            .collect();
        choices.sort_unstable();
        expected_choices.sort_unstable();
        assert_eq!(choices, expected_choices);
        assert_eq!(
            models[0].default_reasoning_effort.as_deref(),
            Some("default")
        );
        assert_eq!(self.calls(), 0);
        models[0].id.clone()
    }

    pub(super) async fn start_turn(
        &self,
        runtime: &Runtime,
        selection: ModelSelection,
    ) -> (ThreadId, Events) {
        let project_id = create_project(runtime, &self.workspace, "Endpoint test").await;
        let thread_id = ThreadId::new();
        let events = runtime.subscribe_events();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Custom endpoint turn".into(),
                model_selection: selection,
                runtime_mode: RuntimeMode::ApprovalRequired,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: Some(MessageInput {
                    message_id: MessageId::new(),
                    text: "Read the workspace file.".into(),
                    attachments: vec![],
                    output_schema: None,
                }),
            })
            .await
            .unwrap();
        (thread_id, events)
    }

    pub(super) async fn edit_during_approval(
        &self,
        runtime: &Runtime,
        settings: &mut Settings,
        thread_id: &ThreadId,
        mut events: Events,
    ) {
        let mut approved = false;
        'terminal: loop {
            for event in events.recv().await.unwrap() {
                if let DomainEventKind::RuntimeRequestUpdated { request } = &event.event.kind
                    && request.thread_id == *thread_id
                    && request.resolved_at.is_none()
                {
                    assert!(
                        !tokio::fs::try_exists(&self.output).await.unwrap(),
                        "write happened before approval"
                    );
                    self.edit_model(runtime, settings).await;
                    runtime
                        .resolve_permission(
                            thread_id.clone(),
                            request.id.clone(),
                            PermissionDecision::Accept,
                        )
                        .await
                        .unwrap();
                    approved = true;
                }
                if let DomainEventKind::RunUpdated { run } = event.event.kind
                    && run.thread_id == *thread_id
                    && !run.status.is_active()
                {
                    assert_eq!(
                        run.status,
                        RunStatus::Completed,
                        "{:?}; upstream calls: {}",
                        run.error,
                        self.calls()
                    );
                    break 'terminal;
                }
            }
        }
        let state = runtime.load_thread(thread_id.clone()).await.unwrap();
        assert!(
            state
                .messages
                .iter()
                .any(|message| message.role == MessageRole::Assistant
                    && message.text.contains(REPLY))
        );
        assert!(approved, "the edit never requested approval");
        assert_eq!(self.calls(), 3);
    }

    async fn edit_model(&self, runtime: &Runtime, settings: &mut Settings) {
        let (before, error) = settings.list().await;
        assert!(error.is_none());
        let before = before.unwrap();
        assert_eq!(before[0]["id"], self.custom.id);
        assert_eq!(
            before[0]["reasoning"]["effort"],
            json!([self.efforts.first])
        );
        assert_eq!(
            before[0]["endpoint"],
            format!("http://{}/gateway/v1/", self.upstream_address)
        );
        assert_eq!(before[0]["model"], MODEL);
        assert_eq!(before[0]["has_api_key"], true);
        assert!(before[0].get("api_key").is_none());
        let entered = json!({"entered": self.state.edited_key});
        let (_, error) = settings
            .update(self.edit(json!({"effort": ["default"]}), entered.clone()))
            .await;
        let error = error.unwrap().message;
        assert!(error.contains("reserved"), "{error}");
        assert!(!error.contains(&self.state.edited_key));
        let (unchanged, _) = settings.list().await;
        assert_eq!(unchanged, Some(before));
        let (result, error) = settings
            .update(self.edit(self.efforts.new_reasoning.clone(), entered))
            .await;
        assert!(error.is_none(), "{error:?}");
        assert_eq!(result, Some(json!(self.custom.id)));
        let (listed, _) = settings.list().await;
        let listed = listed.unwrap();
        assert_eq!(listed[0]["name"], EDITED_NAME);
        assert_eq!(listed[0]["model"], EDITED_MODEL);
        assert_eq!(
            listed[0]["endpoint"],
            format!("{}/", self.edited_endpoint())
        );
        assert!(!listed.to_string().contains(&self.state.edited_key));
        self.assert_edit_applied(runtime).await;
    }

    async fn assert_edit_applied(&self, runtime: &Runtime) {
        assert_eq!(
            runtime
                .providers()
                .into_iter()
                .find(|provider| provider.instance_id == self.custom.id)
                .unwrap()
                .display_name,
            EDITED_NAME
        );
        let refreshed = runtime
            .provider_models(&self.custom.id, self.workspace.to_str().unwrap(), None)
            .await
            .unwrap();
        let offers = |id: &str| {
            refreshed[0]
                .reasoning_efforts
                .iter()
                .any(|choice| choice.id == id)
        };
        assert!(offers(self.efforts.next));
        assert!(!offers(self.efforts.first));
        assert_eq!(refreshed[0].name, EDITED_NAME);
        assert_eq!(self.calls(), 2);
    }

    pub(super) async fn follow_up_turns(
        &self,
        runtime: &Runtime,
        settings: &mut Settings,
        thread_id: &ThreadId,
        mut selection: ModelSelection,
    ) {
        for (index, next) in [None, Some(self.efforts.next), None]
            .into_iter()
            .enumerate()
        {
            if let Some(next) = next {
                selection.options.insert("effort".into(), json!(next));
                runtime
                    .update_thread(UpdateThreadInput {
                        thread_id: thread_id.clone(),
                        model_selection: Some(selection.clone()),
                        title: None,
                        interaction_mode: None,
                        runtime_mode: None,
                        worktree_isolation: None,
                    })
                    .await
                    .unwrap();
            }
            if index == 2 {
                self.drop_reasoning(runtime, settings).await;
            }
            acknowledge(runtime, thread_id).await;
        }
        assert_eq!(self.calls(), 6);
        let state = runtime.load_thread(thread_id.clone()).await.unwrap();
        assert_eq!(
            state
                .messages
                .iter()
                .filter(|message| message.role == MessageRole::Assistant
                    && message.text.contains(REPLY))
                .count(),
            1,
            "ACP history replay duplicated messages in Meridian"
        );
    }

    async fn drop_reasoning(&self, runtime: &Runtime, settings: &mut Settings) {
        let (result, error) = settings.update(self.edit(json!({}), json!("saved"))).await;
        assert!(error.is_none(), "{error:?}");
        assert_eq!(result, Some(json!(self.custom.id)));
        let models = runtime
            .provider_models(&self.custom.id, self.workspace.to_str().unwrap(), None)
            .await
            .unwrap();
        assert!(models[0].reasoning_efforts.is_empty());
    }

    pub(super) async fn assert_saved_edit(&self) {
        let path = self.data.path().join("custom-models.json");
        let edited: Vec<CustomModelInput> =
            serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        assert!(edited[0].api_key == self.state.edited_key);
        assert_eq!(edited[0].id, self.custom.id);
        assert_eq!(
            edited[0].settings,
            CustomModelSettings {
                name: EDITED_NAME.into(),
                model: EDITED_MODEL.into(),
                endpoint: format!("{}/", self.edited_endpoint()),
                reasoning: CustomReasoning::default(),
                ..self.custom.settings.clone()
            }
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = tokio::fs::metadata(&path)
            .await
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

async fn acknowledge(runtime: &Runtime, thread_id: &ThreadId) {
    let mut events = runtime.subscribe_events();
    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "Please acknowledge.".into(),
        })
        .await
        .unwrap();
    loop {
        for event in events.recv().await.unwrap() {
            if let DomainEventKind::RunUpdated { run } = event.event.kind
                && run.thread_id == *thread_id
                && !run.status.is_active()
            {
                assert_eq!(run.status, RunStatus::Completed, "{:?}", run.error);
                return;
            }
        }
    }
}
