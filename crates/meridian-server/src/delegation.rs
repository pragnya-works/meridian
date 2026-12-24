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

pub const SERVER_NAME: &str = "meridian-agents";

pub(crate) const MAX_DEPTH: usize = 2;
pub(crate) const MAX_TASKS: usize = 24;
pub(crate) const RUNNING_AT_DEPTH: [usize; MAX_DEPTH] = [6, 4];

#[derive(Clone, Debug)]
pub struct RelayCommand {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Clone)]
struct Caller {
    turn: Weak<Turn>,
    node: Option<TurnItemId>,
}

#[derive(Default)]
struct Access {
    tokens: HashMap<ThreadId, String>,
    callers: HashMap<ThreadId, Caller>,
}

struct Shared {
    providers: Arc<ProviderRegistry>,
    relay: RelayCommand,
    address: SocketAddr,
    access: Mutex<Access>,
}

async fn raised(flag: &mut watch::Receiver<bool>) {
    let _ = flag.wait_for(|raised| *raised).await;
}

#[derive(Clone)]
pub(crate) struct Delegation(Arc<Shared>);

impl Delegation {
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

    pub(crate) fn wrap(&self, driver: Arc<dyn ProviderDriver>) -> Arc<dyn ProviderDriver> {
        Arc::new(driver::DelegatingDriver::new(driver, self.clone()))
    }

    pub(crate) fn revoke(&self, thread_id: &ThreadId) {
        let mut access = self.access();
        access.tokens.remove(thread_id);
        access.callers.remove(thread_id);
    }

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

    fn holder(&self, token: &str) -> Option<ThreadId> {
        let access = self.access();
        let mut tokens = access.tokens.iter();
        tokens
            .find(|(_, held)| held.as_str() == token)
            .map(|(thread_id, _)| thread_id.clone())
    }

    fn caller(&self, thread_id: &ThreadId) -> Option<(Arc<Turn>, Option<TurnItemId>)> {
        let caller = self.access().callers.get(thread_id).cloned()?;
        Some((caller.turn.upgrade()?, caller.node))
    }

    fn access(&self) -> MutexGuard<'_, Access> {
        self.0.access.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
