//! A runtime with a single agent.

use crate::app::{App, launch};
use meridian_core::domain::RuntimeMode;
use meridian_provider::ProviderDriver;
use std::sync::Arc;

impl App {
    /// A thread of `provider` in a runtime with its database on disk.
    pub async fn in_mode(provider: Arc<dyn ProviderDriver>, mode: RuntimeMode) -> Self {
        let data = tempfile::tempdir().unwrap();
        let instance = provider.instance_id().to_owned();
        let runtime = launch(data.path(), vec![provider]).await;
        Self::open(data, runtime, &instance, mode).await
    }
}
