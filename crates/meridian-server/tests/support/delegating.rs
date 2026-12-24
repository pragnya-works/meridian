//! A runtime that runs sub-agents for scripted agents which have none, and
//! the test's hold on those agents.

use crate::app::{App, launch};
use crate::tool_agent::{GATES_VAR, SLOW_VAR, STEERS_VAR};
use meridian_core::domain::{
    RunStatus, RuntimeMode, ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, TurnItemId};
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::{ProviderDriver, ReplayProvider};
use meridian_server::{DispatchMessageInput, RelayCommand, Runtime};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, mpsc};
use tokio::time::{Duration, timeout};

pub const AGENT_VAR: &str = "MERIDIAN_TOOL_AGENT";
const LIMIT: Duration = Duration::from_secs(30);

/// The gates scripted agents wait at. Each arrival is a live connection, so
/// its end shows that the agent behind it is gone.
pub struct Gates {
    pub address: String,
    arrivals: Mutex<mpsc::UnboundedReceiver<(String, TcpStream)>>,
    waiting: Mutex<HashMap<String, Vec<TcpStream>>>,
}

impl Gates {
    pub async fn new() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (arrived, arrivals) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let arrived = arrived.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut name = String::new();
                    reader.read_line(&mut name).await.unwrap();
                    let _ = arrived.send((name.trim().to_owned(), reader.into_inner()));
                });
            }
        });
        Self {
            address,
            arrivals: Mutex::new(arrivals),
            waiting: Mutex::default(),
        }
    }

    async fn take(&self, name: &str) -> TcpStream {
        let mut arrivals = self.arrivals.lock().await;
        loop {
            if let Some(stream) = self.waiting.lock().await.get_mut(name).and_then(Vec::pop) {
                return stream;
            }
            let (arrived, stream) = timeout(LIMIT, arrivals.recv())
                .await
                .unwrap_or_else(|_| panic!("nobody arrived at the gate {name}"))
                .unwrap();
            let mut waiting = self.waiting.lock().await;
            waiting.entry(arrived).or_default().push(stream);
        }
    }

    async fn put_back(&self, name: &str, stream: TcpStream) {
        let mut waiting = self.waiting.lock().await;
        waiting.entry(name.to_owned()).or_default().push(stream);
    }

    /// Waits until an agent is held at `name`.
    pub async fn arrived(&self, name: &str) {
        self.held(name, 1).await;
    }

    /// Waits until `count` agents are held at `name`.
    pub async fn held(&self, name: &str, count: usize) {
        let mut held = Vec::new();
        for _ in 0..count {
            held.push(self.take(name).await);
        }
        for stream in held {
            self.put_back(name, stream).await;
        }
    }

    /// Lets one agent held at `name` go on.
    pub async fn open(&self, name: &str) {
        let mut stream = self.take(name).await;
        stream.write_all(b"go\n").await.unwrap();
    }

    /// Waits until the agent held at `name` has ended its prompt or died.
    pub async fn abandoned(&self, name: &str) {
        let mut stream = self.take(name).await;
        let mut rest = Vec::new();
        let read = timeout(LIMIT, stream.read_to_end(&mut rest)).await;
        read.unwrap_or_else(|_| panic!("the agent at {name} is still there"))
            .ok();
    }

    /// Whether anyone is held at `name` right now.
    pub async fn anyone_at(&self, name: &str) -> bool {
        let mut arrivals = self.arrivals.lock().await;
        let mut waiting = self.waiting.lock().await;
        while let Ok((arrived, stream)) = arrivals.try_recv() {
            waiting.entry(arrived).or_default().push(stream);
        }
        waiting.get(name).is_some_and(|held| !held.is_empty())
    }
}

/// A scripted agent registered as `name`, with `flags` set in its process.
pub fn agent(name: &str, gates: &str, flags: &[&str]) -> AcpProvider {
    let program = std::env::current_exe().unwrap();
    let mut env = vec![
        (AGENT_VAR.to_owned(), "1".to_owned()),
        (GATES_VAR.to_owned(), gates.to_owned()),
    ];
    env.extend(flags.iter().map(|flag| (flag.to_string(), "1".to_owned())));
    AcpProvider::new(AcpProviderConfig {
        instance_id: name.into(),
        display_name: name.into(),
        program: program.to_str().unwrap().into(),
        args: vec![],
        env,
        mcp_servers: json!([]),
    })
}

/// A `do:` prompt.
pub fn script(steps: Value) -> String {
    format!("do:{steps}")
}

/// The step that gives the task to the agent that is slow to start.
pub fn delegate_slow(title: &str, steps: Value) -> Value {
    let args = json!({"title": title, "agent": "slow", "task": script(steps)});
    json!({"tool": "delegate_task", "args": args})
}

/// The step that starts a sub-agent with its own steps.
pub fn delegate(title: &str, steps: Value) -> Value {
    json!({"tool": "delegate_task", "args": {"title": title, "task": script(steps)}})
}

pub struct Stage {
    pub app: App,
    pub gates: Gates,
}

/// How the thread's agent is set up.
#[derive(Clone)]
pub struct Setup {
    pub mode: RuntimeMode,
    pub steers: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            mode: RuntimeMode::FullAccess,
            steers: false,
        }
    }
}

pub async fn runtime(data: &std::path::Path, gates: &str, steers: bool) -> Runtime {
    let flags: &[&str] = if steers { &[STEERS_VAR] } else { &[] };
    let agents: Vec<Arc<dyn ProviderDriver>> = vec![
        Arc::new(agent("first", gates, flags)),
        Arc::new(agent("second", gates, flags)),
        Arc::new(agent("slow", gates, &[SLOW_VAR])),
        Arc::new(ReplayProvider::default()),
    ];
    let runtime = launch(data, agents).await;
    let relay = RelayCommand {
        program: std::env::current_exe().unwrap().to_str().unwrap().into(),
        args: vec![],
    };
    runtime.enable_delegation(relay).await.unwrap();
    runtime
}

impl Stage {
    pub async fn new(setup: Setup) -> Self {
        Self::with(setup, Gates::new().await).await
    }

    /// A stage whose agents wait at `gates`, which may outlive it.
    pub async fn with(setup: Setup, gates: Gates) -> Self {
        let data = tempfile::tempdir().unwrap();
        let runtime = runtime(data.path(), &gates.address, setup.steers).await;
        let app = App::open(data, runtime, "first", setup.mode).await;
        Self { app, gates }
    }

    pub async fn say(&self, text: String) {
        self.app
            .runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: self.app.thread_id.clone(),
                message_id: MessageId::new(),
                text,
            })
            .await
            .unwrap();
    }

    /// Starts a turn whose agent follows `steps`.
    pub async fn turn(&self, steps: Value) {
        self.say(script(steps)).await;
    }

    pub async fn row(&self, title: &str) -> TurnItemId {
        let state = self.app.wait(|state| row(state, title).is_some()).await;
        row(&state, title).unwrap().id.clone()
    }

    /// Waits for every run to end, and returns the state. Nothing of an ended
    /// turn is left open, on screen or waiting for the user.
    pub async fn done(&self) -> ThreadState {
        let state = self.app.finished().await;
        let open = state.turn_items.iter().filter(|item| item.status.is_open());
        assert_eq!(open.count(), 0, "{state:#?}");
        let waiting = state.runtime_requests.iter();
        let waiting = waiting.filter(|request| request.resolved_at.is_none());
        assert_eq!(waiting.count(), 0, "{state:#?}");
        state
    }

    pub async fn completed(&self) -> ThreadState {
        let state = self.done().await;
        let last = state.runs.last().unwrap();
        assert_eq!(last.status, RunStatus::Completed, "{state:#?}");
        state
    }
}

pub fn row<'a>(state: &'a ThreadState, title: &str) -> Option<&'a TurnItem> {
    let mut rows = state
        .turn_items
        .iter()
        .filter(|item| item.launches_agent() && item.title.as_deref() == Some(title));
    rows.next_back()
}

/// What the thread's own agent replied, all of it.
pub fn replies(state: &ThreadState) -> String {
    let replies = state
        .messages
        .iter()
        .filter(|message| message.role == meridian_core::domain::MessageRole::Assistant);
    replies.map(|message| message.text.as_str()).collect()
}

/// Waits until `count` rows of sub-agents have the status `status`.
pub async fn rows_in(stage: &Stage, status: TurnItemStatus, count: usize) -> ThreadState {
    let reached = |state: &ThreadState| {
        let rows = state.turn_items.iter().filter(|item| item.launches_agent());
        rows.filter(|row| row.status == status).count() == count
    };
    stage.app.wait(reached).await
}

/// What the sub-agent behind `launch` said.
pub fn said(state: &ThreadState, launch: &TurnItemId) -> String {
    let said = state.turn_items.iter().filter(|item| {
        item.parent_item_id.as_ref() == Some(launch) && item.kind == TurnItemKind::AssistantMessage
    });
    said.filter_map(|item| item.text.as_deref()).collect()
}
