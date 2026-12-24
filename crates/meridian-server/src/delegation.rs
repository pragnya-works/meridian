//! Sub-agents that Meridian runs itself, for agents whose protocol has none.
//!
//! Every ACP agent can use MCP servers, so each is offered one of Meridian's
//! with a `delegate_task` tool. A sub-agent started through it is an ordinary
//! turn of a provider driver, filed under a row of the turn that asked for it.
//! It is shown, stopped, written to and approved like a sub-agent an agent
//! runs itself.
//!
//! Injecting the server into each agent's session, with the tool returning at
//! once and the results arriving as the agent's next input, follows T3 Code
//! (<https://github.com/pingdotgg/t3code>, MIT).

mod calls;
mod drive;
mod driver;
mod events;
mod host;
mod relay;
mod turn;

pub use relay::{ADDRESS_VAR, TOKEN_VAR, relay};

use meridian_core::ids::{ThreadId, TurnItemId};
use meridian_provider::{ProviderDriver, ProviderRegistry};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use tokio::net::TcpListener;
use tokio::sync::watch;
use turn::Turn;

/// The name agents know the server by. Their own tool names carry it.
pub const SERVER_NAME: &str = "meridian-agents";

/// Sub-agents can start sub-agents of their own, and those no further.
pub(crate) const MAX_DEPTH: usize = 2;
/// Sub-agents one turn may start, over its whole length.
pub(crate) const MAX_TASKS: usize = 24;
/// Sub-agents of each depth that work at once. The others wait their turn.
/// Depths do not share places, so one that waits for its own sub-agents can
/// never keep them from starting.
pub(crate) const RUNNING_AT_DEPTH: [usize; MAX_DEPTH] = [6, 4];

/// How an agent starts the process that connects it back to Meridian: a
/// command that calls [`relay`].
#[derive(Clone, Debug)]
pub struct RelayCommand {
    pub program: String,
    pub args: Vec<String>,
}

/// An agent that may call the tools, while its turn runs.
#[derive(Clone)]
struct Caller {
    turn: Weak<Turn>,
    /// The row of the sub-agent, or `None` for the thread's own agent.
    node: Option<TurnItemId>,
}

#[derive(Default)]
struct Access {
    /// What each agent presents, by its thread. A thread keeps its token for
    /// as long as its agent's session can live.
    tokens: HashMap<ThreadId, String>,
    callers: HashMap<ThreadId, Caller>,
}

struct Shared {
    providers: Arc<ProviderRegistry>,
    relay: RelayCommand,
    address: SocketAddr,
    access: Mutex<Access>,
}

/// Waits for a stop flag to be raised, or for whoever could raise it to go.
/// It hands back nothing, so no lock on the flag outlives the wait.
async fn raised(flag: &mut watch::Receiver<bool>) {
    let _ = flag.wait_for(|raised| *raised).await;
}

#[derive(Clone)]
pub(crate) struct Delegation(Arc<Shared>);

impl Delegation {
    /// Listens on this machine for the agents' relays until `shutdown` closes.
    pub(crate) async fn start(
        providers: Arc<ProviderRegistry>,
        relay: RelayCommand,
        shutdown: watch::Receiver<()>,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let shared = Arc::new(Shared {
            providers,
            relay,
            address: listener.local_addr()?,
            access: Mutex::default(),
        });
        tokio::spawn(host::accept(listener, Arc::downgrade(&shared), shutdown));
        Ok(Self(shared))
    }

    /// `driver` with sub-agents of Meridian's own, for one turn.
    pub(crate) fn wrap(&self, driver: Arc<dyn ProviderDriver>) -> Arc<dyn ProviderDriver> {
        Arc::new(driver::DelegatingDriver::new(driver, self.clone()))
    }

    /// Forgets what a thread's agent presented, once its session is gone.
    pub(crate) fn revoke(&self, thread_id: &ThreadId) {
        let mut access = self.access();
        access.tokens.remove(thread_id);
        access.callers.remove(thread_id);
    }

    /// The agents a task can be handed to, by name. The replay provider only
    /// plays back recordings.
    fn agents(&self) -> Vec<String> {
        let mut agents = self.0.providers.instance_ids();
        agents.retain(|agent| self.agent(agent).is_some());
        agents.sort();
        agents
    }

    fn agent(&self, name: &str) -> Option<Arc<dyn ProviderDriver>> {
        let driver = self.0.providers.get(name).ok()?;
        (driver.descriptor().driver != "replay").then_some(driver)
    }

    /// The server to offer the agent of `thread_id`, in ACP's form. The token
    /// goes through the environment, where other users cannot read it.
    fn tool_server(&self, thread_id: &ThreadId) -> Value {
        let token = self
            .access()
            .tokens
            .entry(thread_id.clone())
            .or_insert_with(|| {
                let random = uuid::Uuid::new_v4().simple().to_string();
                format!("{random}{}", uuid::Uuid::new_v4().simple())
            })
            .clone();
        json!({
            "name": SERVER_NAME,
            "command": self.0.relay.program,
            "args": self.0.relay.args,
            "env": [
                {"name": ADDRESS_VAR, "value": self.0.address.to_string()},
                {"name": TOKEN_VAR, "value": token},
            ],
        })
    }

    fn admit(&self, thread_id: &ThreadId, turn: &Arc<Turn>, node: Option<TurnItemId>) {
        let caller = Caller {
            turn: Arc::downgrade(turn),
            node,
        };
        self.access().callers.insert(thread_id.clone(), caller);
    }

    fn dismiss(&self, thread_id: &ThreadId) {
        self.access().callers.remove(thread_id);
    }

    /// The agent thread that `token` belongs to.
    fn holder(&self, token: &str) -> Option<ThreadId> {
        let access = self.access();
        let mut tokens = access.tokens.iter();
        tokens
            .find(|(_, held)| held.as_str() == token)
            .map(|(thread_id, _)| thread_id.clone())
    }

    /// The turn that the agent of `thread_id` is working in right now.
    fn caller(&self, thread_id: &ThreadId) -> Option<(Arc<Turn>, Option<TurnItemId>)> {
        let caller = self.access().callers.get(thread_id).cloned()?;
        Some((caller.turn.upgrade()?, caller.node))
    }

    fn access(&self) -> MutexGuard<'_, Access> {
        // Every change is a single map operation.
        self.0.access.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
