mod opencode;
mod relay;
mod settings;
mod storage;
#[cfg(test)]
mod tests;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::post;
use meridian_provider::ProviderRegistry;
use meridian_provider::acp::AcpProvider;
use opencode::OpenCode;
use relay::{Relay, Route, forward};
use settings::NOT_SAVED;
pub use settings::{
    ApiKey, CustomModelEdit, CustomModelInput, CustomModelSettings, CustomReasoning, ModelProtocol,
    SavedCustomModel,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use storage::{read_configs, relay_client, save_configs};
use tokio::sync::Mutex;

pub(crate) struct CustomModels {
    path: PathBuf,
    registry: ProviderRegistry,
    models: Mutex<SavedModels>,
    relay: Arc<Relay>,
    address: std::net::SocketAddr,
    listener: tokio::task::JoinHandle<()>,
}

struct SavedModels {
    configs: Vec<CustomModelInput>,
    active: BTreeMap<String, ActiveModel>,
}

struct ActiveModel {
    driver: Arc<AcpProvider>,
    storage: Arc<tempfile::TempDir>,
}

impl Drop for CustomModels {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

impl CustomModels {
    pub async fn open(path: PathBuf, mut registry: ProviderRegistry) -> Result<Self, String> {
        let models = read_configs(&path).await?;
        let client = relay_client()?;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| "Could not open the local model relay.")?;
        let address = listener
            .local_addr()
            .map_err(|_| "Could not read the model relay address.")?;
        let relay = Arc::new(Relay {
            client,
            routes: Default::default(),
        });
        let mut validated = Vec::new();
        let mut active = BTreeMap::new();
        let mut seen = std::collections::HashSet::new();
        let agent = if models.is_empty() {
            None
        } else {
            OpenCode::find().await.ok()
        };
        for mut model in models {
            let base = model.validate()?;
            if registry.get(&model.id).is_ok() || !seen.insert(model.id.clone()) {
                return Err(format!("Custom model ID '{}' is already used.", model.id));
            }
            if let Some(agent) = &agent {
                let running = agent.prepare(&model, base, &relay, address).await?;
                registry.register(running.driver.clone());
                active.insert(model.id.clone(), running);
            }
            validated.push(model);
        }
        let router = Router::new()
            .route("/{route}/{*operation}", post(forward))
            .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
            .with_state(relay.clone());
        let listener = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self {
            path,
            registry,
            models: Mutex::new(SavedModels {
                configs: validated,
                active,
            }),
            relay,
            address,
            listener,
        })
    }

    pub async fn test_connection(&self, draft: CustomModelEdit) -> Result<(), String> {
        let mut input = if draft.api_key == ApiKey::Saved {
            let models = self.models.lock().await;
            let saved = models.configs.iter().find(|model| model.id == draft.id);
            draft.resolve(saved)?
        } else {
            draft.resolve(None)?
        };
        let base = input.validate_endpoint()?;
        let route = Route::new(&input, base)?;
        tokio::time::timeout(Duration::from_secs(20), route.probe(&self.relay.client))
            .await
            .map_err(|_| "The endpoint did not answer within 20 seconds.".to_owned())?
    }

    pub async fn add(&self, mut input: CustomModelInput) -> Result<String, String> {
        let base = input.validate()?;
        let mut models = self.models.lock().await;
        if self.registry.get(&input.id).is_ok()
            || models.configs.iter().any(|model| model.id == input.id)
        {
            return Err("This custom ID is already in use.".into());
        }
        let (driver, storage, route) = OpenCode::find()
            .await?
            .prepare_unregistered(&input, base, self.address, None)
            .await?;
        let id = input.id.clone();
        let mut saved = models.configs.clone();
        saved.push(input);
        models.configs = self.persist(saved).await?;
        let active = ActiveModel {
            driver: Arc::new(driver),
            storage,
        };
        self.relay.insert(route).await;
        self.registry.clone().register(active.driver.clone());
        models.active.insert(id.clone(), active);
        Ok(id)
    }

    pub async fn list(&self) -> Vec<SavedCustomModel> {
        self.models
            .lock()
            .await
            .configs
            .iter()
            .map(|input| SavedCustomModel {
                id: input.id.clone(),
                settings: input.settings.clone(),
                has_api_key: !input.api_key.is_empty(),
            })
            .collect()
    }

    pub async fn update(&self, edit: CustomModelEdit) -> Result<String, String> {
        let mut models = self.models.lock().await;
        let mut saved = models.configs.clone();
        let index = saved
            .iter()
            .position(|input| input.id == edit.id)
            .ok_or(NOT_SAVED)?;
        let mut input = edit.resolve(Some(&saved[index]))?;
        let base = input.validate()?;
        if input == saved[index] {
            return Ok(input.id);
        }
        let replacement = match models.active.get(&input.id) {
            Some(active) => Some(
                OpenCode::find()
                    .await?
                    .prepare_unregistered(&input, base, self.address, Some(active.storage.clone()))
                    .await?,
            ),
            None => None,
        };
        let id = input.id.clone();
        saved[index] = input;
        models.configs = self.persist(saved).await?;
        if let (Some(active), Some((driver, _, route))) = (models.active.get(&id), replacement) {
            self.relay.insert(route).await;
            active.driver.replace_fixed_model(driver);
        }
        Ok(id)
    }

    async fn persist(&self, saved: Vec<CustomModelInput>) -> Result<Vec<CustomModelInput>, String> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || save_configs(&path, saved))
            .await
            .map_err(|_| "Could not save the custom model.")?
    }
}
