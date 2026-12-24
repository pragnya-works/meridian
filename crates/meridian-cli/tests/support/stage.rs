use super::model::Model;
use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, RuntimeMode, ThreadState,
};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::codex::{CodexConfig, CodexProvider};
use meridian_provider::{ProviderDriver, ProviderRegistry};
use meridian_server::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, RelayCommand, Runtime,
};
use meridian_store::Store;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use tokio::time::{Duration, timeout};

pub const DEADLINE: Duration = Duration::from_secs(60);

pub struct Stage {
    pub model: Model,
    pub runtime: Runtime,
    pub thread_id: ThreadId,
    pub data: tempfile::TempDir,
    agent: Agent,
}

pub fn codex(model: &Model, home: &Path) -> Arc<dyn ProviderDriver> {
    let config = format!(
        "model = \"gpt-5.1\"\nmodel_provider = \"scripted\"\n\n[model_providers.scripted]\n\
         name = \"scripted\"\nbase_url = \"http://{}/v1\"\nwire_api = \"responses\"\n",
        model.address
    );
    std::fs::write(home.join("config.toml"), config).unwrap();
    Arc::new(CodexProvider::new(CodexConfig {
        instance_id: "codex".into(),
        display_name: "Codex".into(),
        program: "codex".into(),
        args: vec!["app-server".into()],
        env: vec![
            ("CODEX_HOME".into(), home.display().to_string()),
            ("NO_PROXY".into(), "127.0.0.1".into()),
            ("no_proxy".into(), "127.0.0.1".into()),
        ],
    }))
}

pub fn opencode(model: &Model, home: &Path) -> Arc<dyn ProviderDriver> {
    let profile = json!({
        "model": "scripted/model",
        "enabled_providers": ["scripted"],
        "providers": {"scripted": {
            "package": "@opencode/ai/providers/openai-compatible",
            "name": "Scripted",
            "env": ["SCRIPTED_KEY"],
            "settings": {"baseURL": format!("http://{}/v1", model.address), "encoding": "none"},
            "models": {"model": {
                "name": "Scripted", "modelID": "model", "tool_call": true,
                "limit": {"context": 100_000, "output": 4_000}
            }}
        }}
    });
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut env = vec![
        ("PATH".to_owned(), std::env::var("PATH").unwrap()),
        ("HOME".to_owned(), text(home)),
        ("SCRIPTED_KEY".to_owned(), "local".to_owned()),
        ("OPENCODE_CONFIG_CONTENT".to_owned(), profile.to_string()),
        ("OPENCODE_DISABLE_MODELS_FETCH".to_owned(), "1".to_owned()),
        ("OPENCODE_DISABLE_PROJECT_CONFIG".to_owned(), "1".to_owned()),
        ("NO_PROXY".to_owned(), "127.0.0.1".to_owned()),
        ("no_proxy".to_owned(), "127.0.0.1".to_owned()),
    ];
    for kind in ["CONFIG", "DATA", "CACHE", "STATE"] {
        let path = home.join(kind.to_lowercase());
        std::fs::create_dir_all(&path).unwrap();
        env.push((format!("XDG_{kind}_HOME"), text(&path)));
    }
    Arc::new(AcpProvider::new(AcpProviderConfig {
        instance_id: "opencode".into(),
        display_name: "OpenCode".into(),
        program: "opencode".into(),
        args: vec!["acp".into()],
        env,
        mcp_servers: json!([]),
    }))
}

pub fn claude(model: &Model, home: &Path) -> Arc<dyn ProviderDriver> {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let env = [
        ("HOME", text(home)),
        ("CLAUDE_CONFIG_DIR", text(&home.join(".claude"))),
        ("ANTHROPIC_BASE_URL", format!("http://{}", model.address)),
        ("ANTHROPIC_API_KEY", "sk-ant-scripted".to_owned()),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".to_owned()),
        ("NO_PROXY", "127.0.0.1".to_owned()),
        ("no_proxy", "127.0.0.1".to_owned()),
    ];
    Arc::new(AcpProvider::new(AcpProviderConfig {
        instance_id: "claude".into(),
        display_name: "Claude Code".into(),
        program: "claude-agent-acp".into(),
        args: vec![],
        env: env.map(|(name, value)| (name.to_owned(), value)).into(),
        mcp_servers: json!([]),
    }))
}

async fn open(data: &Path, driver: Arc<dyn ProviderDriver>) -> Runtime {
    let mut providers = ProviderRegistry::default();
    providers.register(driver);
    let store = Store::open(data.join("state.sqlite")).await.unwrap();
    let runtime = Runtime::new(store, providers).await.unwrap();
    let command = RelayCommand {
        program: env!("CARGO_BIN_EXE_meridian").into(),
        args: vec!["mcp-delegate".into()],
    };
    runtime.enable_delegation(command).await.unwrap();
    runtime
}

pub type Agent = fn(&Model, &Path) -> Arc<dyn ProviderDriver>;

impl Stage {
    pub async fn new(agent: Agent, mode: RuntimeMode) -> Self {
        let model = Model::start().await;
        let data = tempfile::tempdir().unwrap();
        for folder in ["home", "project"] {
            std::fs::create_dir_all(data.path().join(folder)).unwrap();
        }
        let driver = agent(&model, &data.path().join("home"));
        let instance = driver.instance_id().to_owned();
        let runtime = open(data.path(), driver).await;
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Project".into(),
                workspace_root: data.path().join("project").display().to_string(),
            })
            .await
            .unwrap();
        let thread_id = ThreadId::new();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Work".into(),
                model_selection: ModelSelection {
                    provider_instance_id: instance,
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: mode,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: None,
            })
            .await
            .unwrap();
        Self {
            model,
            runtime,
            thread_id,
            data,
            agent,
        }
    }

    pub async fn restart(self) -> Self {
        let Self {
            model,
            runtime,
            thread_id,
            data,
            agent,
        } = self;
        drop(runtime);
        let driver = agent(&model, &data.path().join("home"));
        let runtime = open(data.path(), driver).await;
        Self {
            model,
            runtime,
            thread_id,
            data,
            agent,
        }
    }

    pub async fn say(&self, text: &str) {
        self.runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: self.thread_id.clone(),
                message_id: MessageId::new(),
                text: text.into(),
            })
            .await
            .unwrap();
    }

    pub async fn wait(&self, done: impl Fn(&ThreadState) -> bool) -> ThreadState {
        let mut events = self.runtime.subscribe_events();
        let load = || self.runtime.load_thread(self.thread_id.clone());
        let settled = timeout(DEADLINE, async {
            loop {
                let state = load().await.unwrap();
                if done(&state) {
                    return state;
                }
                for request in &state.runtime_requests {
                    if request.resolved_at.is_none() && request.decision.is_none() {
                        let _ = self
                            .runtime
                            .resolve_permission(
                                self.thread_id.clone(),
                                request.id.clone(),
                                PermissionDecision::Accept,
                            )
                            .await;
                    }
                }
                events.recv().await.unwrap();
            }
        });
        match settled.await {
            Ok(state) => state,
            Err(_) => panic!("timed out with {:#?}", load().await),
        }
    }
}

pub fn ended(state: &ThreadState) -> bool {
    !state.runs.is_empty() && state.runs.iter().all(|run| run.status.is_terminal())
}
