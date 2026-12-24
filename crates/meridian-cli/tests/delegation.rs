//! The sub-agent relay as agents run it, and real agents delegating through it.
//!
//! The tests with real agents are ignored by default: they need `codex`,
//! `opencode`, or `claude` with `claude-agent-acp`, on `PATH`. No account or
//! network is used; a scripted model stands in for theirs.

#![cfg(unix)]

#[path = "support/model.rs"]
mod model;

use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, RuntimeMode, ThreadState, TurnItemKind,
    TurnItemStatus,
};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::codex::{CodexConfig, CodexProvider};
use meridian_provider::{ProviderDriver, ProviderRegistry};
use meridian_server::{
    ADDRESS_VAR, CreateProjectInput, CreateThreadInput, DispatchMessageInput, RelayCommand,
    Runtime, TOKEN_VAR,
};
use meridian_store::Store;
use model::{ANSWER, Model};
use serde_json::json;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::time::{Duration, timeout};

const DEADLINE: Duration = Duration::from_secs(60);

/// The relay, started as an agent starts it.
fn relay(home: &Path) -> Command {
    let mut relay = Command::new(env!("CARGO_BIN_EXE_meridian"));
    relay
        .arg("mcp-delegate")
        .env("HOME", home)
        .env_remove(ADDRESS_VAR)
        .env_remove(TOKEN_VAR)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    relay
}

#[tokio::test]
async fn the_relay_carries_both_directions_until_one_side_goes() {
    let home = tempfile::tempdir().unwrap();
    for server_goes in [true, false] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mut child = relay(home.path())
            .env(ADDRESS_VAR, listener.local_addr().unwrap().to_string())
            .env(TOKEN_VAR, "the-token")
            .spawn()
            .unwrap();
        let (stream, _) = timeout(DEADLINE, listener.accept()).await.unwrap().unwrap();
        let (read, mut write) = stream.into_split();
        let mut from_agent = BufReader::new(read).lines();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let token = timeout(DEADLINE, from_agent.next_line()).await.unwrap();
        assert_eq!(token.unwrap().as_deref(), Some("the-token"));
        stdin.write_all(b"ask\n").await.unwrap();
        let asked = timeout(DEADLINE, from_agent.next_line()).await.unwrap();
        assert_eq!(asked.unwrap().as_deref(), Some("ask"));
        write.write_all(b"answer\n").await.unwrap();
        let answered = timeout(DEADLINE, stdout.next_line()).await.unwrap();
        assert_eq!(answered.unwrap().as_deref(), Some("answer"));
        if server_goes {
            drop((from_agent, write));
        } else {
            drop(stdin);
        }
        let status = timeout(DEADLINE, child.wait()).await;
        let status = status.expect("the relay outlived a side").unwrap();
        assert!(status.success(), "server went: {server_goes}");
    }
}

#[tokio::test]
async fn the_relay_fails_when_it_was_not_started_by_meridian() {
    let home = tempfile::tempdir().unwrap();
    let status = timeout(DEADLINE, relay(home.path()).status()).await;
    assert!(!status.unwrap().unwrap().success());
}

struct Stage {
    model: Model,
    runtime: Runtime,
    thread_id: ThreadId,
    _data: tempfile::TempDir,
}

fn codex(model: &Model, home: &Path) -> Arc<dyn ProviderDriver> {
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

fn opencode(model: &Model, home: &Path) -> Arc<dyn ProviderDriver> {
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

fn claude(model: &Model, home: &Path) -> Arc<dyn ProviderDriver> {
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

type Agent = fn(&Model, &Path) -> Arc<dyn ProviderDriver>;

impl Stage {
    async fn new(agent: Agent, mode: RuntimeMode) -> Self {
        let model = Model::start().await;
        let data = tempfile::tempdir().unwrap();
        let home = data.path().join("home");
        let project = data.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let driver = agent(&model, &home);
        let instance = driver.instance_id().to_owned();
        let mut providers = ProviderRegistry::default();
        providers.register(driver);
        let store = Store::open(data.path().join("state.sqlite")).await.unwrap();
        let runtime = Runtime::new(store, providers).await.unwrap();
        let command = RelayCommand {
            program: env!("CARGO_BIN_EXE_meridian").into(),
            args: vec!["mcp-delegate".into()],
        };
        runtime.enable_delegation(command).await.unwrap();
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Project".into(),
                workspace_root: project.display().to_string(),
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
            _data: data,
        }
    }

    async fn say(&self, text: &str) {
        self.runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: self.thread_id.clone(),
                message_id: MessageId::new(),
                text: text.into(),
            })
            .await
            .unwrap();
    }

    /// Waits for the committed state to satisfy `done`, accepting whatever the
    /// agent asks to be allowed on the way.
    async fn wait(&self, done: impl Fn(&ThreadState) -> bool) -> ThreadState {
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
                        // Already answered when another event shows it again.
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

fn ended(state: &ThreadState) -> bool {
    !state.runs.is_empty() && state.runs.iter().all(|run| run.status.is_terminal())
}

/// The agent starts a sub-agent through the tool, hears its answer, and the
/// timeline shows both.
async fn delegates(agent: Agent, mode: RuntimeMode) {
    let stage = Stage::new(agent, mode).await;
    stage.say("DELEGATE Scout answer").await;
    let state = stage.wait(ended).await;
    let rows: Vec<_> = state
        .turn_items
        .iter()
        .filter(|item| item.launches_agent() && item.title.as_deref() == Some("Scout"))
        .collect();
    assert_eq!(rows.len(), 1, "{state:#?}");
    assert_eq!(rows[0].status, TurnItemStatus::Completed, "{state:#?}");
    let said: String = state
        .turn_items
        .iter()
        .filter(|item| {
            item.parent_item_id.as_ref() == Some(&rows[0].id)
                && item.kind == TurnItemKind::AssistantMessage
        })
        .filter_map(|item| item.text.as_deref())
        .collect();
    assert_eq!(said, ANSWER);
    let report = stage
        .model
        .asked(|ask| ask.users.contains("sub-agents of yours have finished"))
        .await;
    assert!(report.users.contains(ANSWER), "{}", report.users);
    assert!(state.turn_items.iter().all(|item| !item.status.is_open()));
}

/// The sub-agent's model never answers, and stopping it ends it and the turn.
async fn stops(agent: Agent) {
    let stage = Stage::new(agent, RuntimeMode::FullAccess).await;
    stage.say("DELEGATE Scout hold").await;
    stage
        .model
        .asked(|ask| ask.users.contains("CHILD hold"))
        .await;
    let state = stage
        .wait(|state| state.turn_items.iter().any(|item| item.launches_agent()))
        .await;
    let row = state.turn_items.iter().find(|item| item.launches_agent());
    let row = row.unwrap().id.clone();
    stage
        .runtime
        .stop_sub_agent(stage.thread_id.clone(), row.clone())
        .await
        .unwrap();
    let state = stage.wait(ended).await;
    let row = state.turn_items.iter().find(|item| item.id == row).unwrap();
    assert_eq!(row.status, TurnItemStatus::Cancelled, "{state:#?}");
    assert!(state.turn_items.iter().all(|item| !item.status.is_open()));
}

#[tokio::test]
#[ignore = "requires codex on PATH"]
async fn real_codex_delegates_to_a_sub_agent() {
    delegates(codex, RuntimeMode::FullAccess).await;
}

#[tokio::test]
#[ignore = "requires codex on PATH"]
async fn real_codex_delegates_when_it_must_ask_first() {
    delegates(codex, RuntimeMode::ApprovalRequired).await;
}

#[tokio::test]
#[ignore = "requires codex on PATH"]
async fn real_codex_sub_agent_can_be_stopped() {
    stops(codex).await;
}

#[tokio::test]
#[ignore = "requires opencode on PATH"]
async fn real_opencode_delegates_to_a_sub_agent() {
    delegates(opencode, RuntimeMode::FullAccess).await;
}

#[tokio::test]
#[ignore = "requires opencode on PATH"]
async fn real_opencode_delegates_when_it_must_ask_first() {
    delegates(opencode, RuntimeMode::ApprovalRequired).await;
}

#[tokio::test]
#[ignore = "requires opencode on PATH"]
async fn real_opencode_sub_agent_can_be_stopped() {
    stops(opencode).await;
}

#[tokio::test]
#[ignore = "requires claude and claude-agent-acp on PATH"]
async fn real_claude_delegates_to_a_sub_agent() {
    delegates(claude, RuntimeMode::FullAccess).await;
}

#[tokio::test]
#[ignore = "requires claude and claude-agent-acp on PATH"]
async fn real_claude_delegates_when_it_must_ask_first() {
    delegates(claude, RuntimeMode::ApprovalRequired).await;
}

#[tokio::test]
#[ignore = "requires claude and claude-agent-acp on PATH"]
async fn real_claude_sub_agent_can_be_stopped() {
    stops(claude).await;
}
