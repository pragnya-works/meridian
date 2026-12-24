//! The lock that lets one runtime at a time own a database.
//!
//! Two layers keep this deterministic:
//!
//! - Across processes, an OS file lock. A process takes it the first time it
//!   opens a runtime on the database and keeps it until the process exits.
//!   Releasing it on drop is not reliable: a child spawned by any thread holds
//!   a copy of the descriptor until it execs, which keeps the lock alive after
//!   the runtime is gone.
//! - Within a process, ownership is handed over in memory. Effects keep
//!   running after the last `Runtime` handle drops and each holds a clone of
//!   the lock, so a new runtime waits for them to settle, observed through a
//!   channel closing, and then takes over. A runtime that is still alive is
//!   refused at once, as is another process.

use crate::{Runtime, RuntimeError, RuntimeResult};
use meridian_store::Store;
use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::timeout;

/// How long a new runtime waits for a dropped one's in-flight effects.
const HANDOVER: Duration = Duration::from_secs(30);

static HELD: LazyLock<Mutex<HashMap<PathBuf, Held>>> = LazyLock::new(Mutex::default);

/// A database this process has locked, and the runtime that owns it now.
struct Held {
    _file: File,
    /// Closes when the owning runtime's last handle is dropped.
    owner: watch::Receiver<()>,
    /// Closes when the owner's effects have all settled.
    released: watch::Receiver<()>,
}

pub(crate) struct DatabaseLock {
    _released: Option<watch::Sender<()>>,
}

impl DatabaseLock {
    /// Takes the lock for `store`. `owner` closes when the runtime that will
    /// hold it is dropped.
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
                        // Locked with the registry held, so two runtimes in
                        // this process cannot both take the file lock.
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
            // `changed` only returns once the sender is gone.
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if timeout(remaining, released.changed()).await.is_err() {
                return Err(already_running());
            }
        }
    }
}

impl Runtime {
    /// Whether giving the database up now would cut work short, such as an
    /// agent's turn. What only waits to start is kept for the next owner.
    pub async fn is_working(&self) -> RuntimeResult<bool> {
        Ok(self.store.has_running_effects().await?)
    }
}

impl RuntimeError {
    /// Whether another runtime owns the database.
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

/// The lock file's path with its directory resolved, so every spelling of the
/// same database maps to one entry.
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
