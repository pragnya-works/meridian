use crate::Runtime;
use crate::error::{RuntimeError, RuntimeResult};
use meridian_store::Store;
use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::timeout;

const HANDOVER: Duration = Duration::from_secs(30);

static HELD: LazyLock<Mutex<HashMap<PathBuf, Held>>> = LazyLock::new(Mutex::default);

struct Held {
    _file: File,
    owner: watch::Receiver<()>,
    released: watch::Receiver<()>,
}

pub(crate) struct DatabaseLock {
    _released: Option<watch::Sender<()>>,
}

impl DatabaseLock {
    pub(crate) async fn acquire(
        store: &Store,
        owner: watch::Receiver<()>,
    ) -> RuntimeResult<Arc<Self>> {
        let Some(key) = key(store) else {
            return Ok(Arc::new(Self { _released: None }));
        };
        let deadline = tokio::time::Instant::now() + HANDOVER;
        loop {
            let mut released = {
                let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
                match held.get_mut(&key) {
                    Some(entry) if entry.released.has_changed().is_err() => {
                        let (released_tx, released) = watch::channel(());
                        entry.owner = owner;
                        entry.released = released;
                        return Ok(Arc::new(Self {
                            _released: Some(released_tx),
                        }));
                    }
                    Some(entry) if entry.owner.has_changed().is_err() => entry.released.clone(),
                    Some(_) => return Err(already_running()),
                    None => {
                        let file = store.lock_runtime()?.ok_or_else(already_running)?;
                        let (released_tx, released) = watch::channel(());
                        held.insert(
                            key,
                            Held {
                                _file: file,
                                owner,
                                released,
                            },
                        );
                        return Ok(Arc::new(Self {
                            _released: Some(released_tx),
                        }));
                    }
                }
            };
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if timeout(remaining, released.changed()).await.is_err() {
                return Err(already_running());
            }
        }
    }
}

impl Runtime {
    pub async fn is_working(&self) -> RuntimeResult<bool> {
        Ok(self.store.has_running_effects().await?)
    }
}

impl RuntimeError {
    pub fn is_already_running(&self) -> bool {
        matches!(
            self,
            Self::Store(meridian_store::StoreError::RuntimeAlreadyRunning)
        )
    }
}

fn already_running() -> RuntimeError {
    meridian_store::StoreError::RuntimeAlreadyRunning.into()
}

fn key(store: &Store) -> Option<PathBuf> {
    let path = store.runtime_lock_path()?;
    let directory = path
        .parent()
        .and_then(|parent| std::fs::canonicalize(parent).ok());
    Some(match (directory, path.file_name()) {
        (Some(directory), Some(name)) => directory.join(name),
        _ => path,
    })
}
