#[path = "runtime/agents.rs"]
mod agents;
#[path = "runtime/deletion.rs"]
mod deletion;
#[path = "runtime/durability.rs"]
mod durability;
#[path = "runtime/fork_files.rs"]
mod fork_files;
#[path = "runtime/forks.rs"]
mod forks;
#[path = "runtime/streaming.rs"]
mod streaming;
#[path = "runtime/titles.rs"]
mod titles;
#[path = "runtime/turns.rs"]
mod turns;
#[path = "runtime/usage.rs"]
mod usage;
#[path = "runtime/workspaces.rs"]
mod workspaces;

use meridian_core::domain::{ModelSelection, RunStatus};
use meridian_core::ids::RunId;
use meridian_core::orchestration::DomainEventKind;
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::Runtime;
use meridian_store::{Store, StoredEvent};
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::time::{Duration, timeout};

fn selection() -> ModelSelection {
    ModelSelection {
        provider_instance_id: "replay".to_owned(),
        model: Some("replay-small".to_owned()),
        options: Default::default(),
    }
}

async fn wait_for_run_status(
    events: &mut broadcast::Receiver<Vec<StoredEvent>>,
    run_id: &RunId,
    status: RunStatus,
) {
    timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await {
                Ok(batch) => {
                    let matched = batch.iter().any(|stored| match &stored.event.kind {
                        DomainEventKind::RunUpdated { run } => {
                            run.id == *run_id && run.status == status
                        }
                        _ => false,
                    });
                    if matched {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => panic!("event stream closed"),
            }
        }
    })
    .await
    .expect("timed out waiting for committed run status");
}

async fn replay_runtime() -> (Runtime, Store) {
    let store = Store::open_in_memory().await.unwrap();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ReplayProvider::default()));
    let runtime = Runtime::new(store.clone(), providers).await.unwrap();
    (runtime, store)
}
