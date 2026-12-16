//! Host-owned model configuration. The coding agent talks to a private
//! loopback relay and never receives the upstream credential.

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use meridian_provider::ProviderRegistry;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::catalog::{Catalog, PRESETS};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::NamedTempFile;
use tokio::io::AsyncReadExt;
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelProtocol {
    #[default]
    OpenAi,
    Anthropic,
}

/// Everything about a saved model except its ID and API key. The ID names
/// the provider instance that threads point at, so it never changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomModelSettings {
    pub name: String,
    pub model: String,
    pub endpoint: String,
    pub protocol: ModelProtocol,
    #[serde(default)]
    pub anthropic_bearer: bool,
    pub context_tokens: u32,
    pub output_tokens: u32,
    #[serde(default, skip_serializing_if = "CustomReasoning::is_empty")]
    pub reasoning: CustomReasoning,
}

/// A new model, and the record saved on the host. Write-only at the RPC
/// boundary: don't derive Debug or return this in responses, logs, or events.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomModelInput {
    pub id: String,
    #[serde(flatten)]
    pub settings: CustomModelSettings,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_key: String,
}

/// The key a connection test or an edit uses. Clients never read a saved
/// key back, so an edit names the one already on the host instead.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiKey {
    /// The key saved for this model ID, if it has one.
    #[default]
    Saved,
    Keyless,
    Entered(String),
}

/// A saved model's new settings, or a draft to test. Write-only, like
/// [`CustomModelInput`].
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct CustomModelEdit {
    pub id: String,
    #[serde(flatten)]
    pub settings: CustomModelSettings,
    pub api_key: ApiKey,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomReasoning {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effort: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<u32>,
}

/// A saved model as clients see it: everything except the key itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedCustomModel {
    pub id: String,
    #[serde(flatten)]
    pub settings: CustomModelSettings,
    pub has_api_key: bool,
}

impl CustomReasoning {
    fn is_empty(&self) -> bool {
        self.effort.is_empty() && self.budgets.is_empty()
    }

    fn validate(&mut self, protocol: ModelProtocol, output_tokens: u32) -> Result<(), String> {
        if self.effort.len().saturating_add(self.budgets.len()) > 16 {
            return Err("Configure up to 16 reasoning choices.".into());
        }
        let mut ids = std::collections::HashSet::new();
        for effort in &mut self.effort {
            *effort = effort.trim().to_owned();
            if effort.is_empty()
                || effort.len() > 32
                || !effort.as_bytes()[0].is_ascii_lowercase()
                || !effort.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')
                })
                || effort == "default"
            {
                return Err("Enter reasoning levels as lowercase IDs using letters, digits, hyphens, or underscores. “default” is reserved.".into());
            }
            if !ids.insert(effort.clone()) {
                return Err("Reasoning choices must be unique.".into());
            }
        }
        if protocol == ModelProtocol::OpenAi && !self.budgets.is_empty() {
            return Err("Thinking budgets require the Anthropic Messages API.".into());
        }
        for budget in &self.budgets {
            if *budget < 1024 || *budget >= output_tokens {
                return Err(
                    "Each thinking budget must be at least 1,024 and less than max output tokens."
                        .into(),
                );
            }
            if !ids.insert(format!("budget-{budget}")) {
                return Err("Reasoning choices must be unique.".into());
            }
        }
        Ok(())
    }

    fn variants(&self, protocol: ModelProtocol) -> Vec<Value> {
        self.effort
            .iter()
            .map(|effort| {
                let body = match protocol {
                    ModelProtocol::OpenAi => json!({"reasoning_effort": effort}),
                    ModelProtocol::Anthropic => json!({
                        "thinking": {"type": "adaptive"},
                        "output_config": {"effort": effort}
                    }),
                };
                json!({"id": effort, "body": body})
            })
            .chain(self.budgets.iter().map(|budget| {
                json!({
                    "id": format!("budget-{budget}"),
                    "name": format!("{budget} thinking tokens"),
                    "body": {"thinking": {"type": "enabled", "budget_tokens": budget}},
                })
            }))
            .collect()
    }
}

impl std::fmt::Debug for CustomModelInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CustomModelInput(..)")
    }
}

impl std::fmt::Debug for CustomModelEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CustomModelEdit(..)")
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Saved => "ApiKey::Saved",
            Self::Keyless => "ApiKey::Keyless",
            Self::Entered(_) => "ApiKey::Entered(..)",
        })
    }
}

impl ApiKey {
    /// Whether sending this carries a credential over the connection.
    pub fn is_entered(&self) -> bool {
        matches!(self, Self::Entered(key) if !key.is_empty())
    }
}

const NOT_SAVED: &str = "This custom model is not saved on the host.";

impl CustomModelEdit {
    /// The record this edit describes, taking the key from `saved` when the
    /// edit keeps it.
    fn resolve(self, saved: Option<&CustomModelInput>) -> Result<CustomModelInput, String> {
        let api_key = match self.api_key {
            ApiKey::Saved => saved
                .filter(|saved| saved.id == self.id)
                .ok_or(NOT_SAVED)?
                .api_key
                .clone(),
            ApiKey::Keyless => String::new(),
            ApiKey::Entered(key) => key,
        };
        Ok(CustomModelInput {
            id: self.id,
            settings: self.settings,
            api_key,
        })
    }
}

impl CustomModelSettings {
    /// Checks the name, token limits, and reasoning choices.
    fn validate_limits(&mut self) -> Result<(), String> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() || self.name.len() > 128 || self.name.chars().any(char::is_control)
        {
            return Err("Enter a display name of up to 128 bytes.".into());
        }
        if self.output_tokens == 0
            || self.context_tokens <= self.output_tokens
            || self.context_tokens > 10_000_000
        {
            return Err(
                "Context must exceed maximum output tokens and be at most 10,000,000.".into(),
            );
        }
        self.reasoning.validate(self.protocol, self.output_tokens)
    }
}

impl CustomModelInput {
    fn validate(&mut self) -> Result<Url, String> {
        self.id = self.id.trim().to_owned();
        if self.id.is_empty()
            || self.id.len() > 64
            || !self.id.as_bytes()[0].is_ascii_lowercase()
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err("Custom ID must start with a lowercase letter and use only lowercase letters, digits, or hyphens (up to 64 characters).".into());
        }
        if self.id == "replay" || PRESETS.iter().any(|preset| preset.id == self.id) {
            return Err("This custom ID is reserved for a built-in agent.".into());
        }
        self.settings.validate_limits()?;
        self.validate_endpoint()
    }

    fn validate_endpoint(&mut self) -> Result<Url, String> {
        let settings = &mut self.settings;
        settings.model = settings.model.trim().to_owned();
        if settings.model.is_empty()
            || settings.model.len() > 256
            || settings.model.chars().any(char::is_whitespace)
            || settings.model.chars().any(char::is_control)
        {
            return Err("Enter the model ID from your endpoint, without spaces.".into());
        }
        if self.api_key.len() > 8192
            || self
                .api_key
                .bytes()
                .any(|byte| !(0x21..=0x7e).contains(&byte))
        {
            return Err("The API key contains unsupported characters or is too long.".into());
        }
        #[cfg(not(unix))]
        if !self.api_key.is_empty() {
            return Err(
                "Saving API keys is not supported on this host. Use a keyless endpoint.".into(),
            );
        }
        let base = settings.endpoint.trim().trim_end_matches('/');
        let mut url = Url::parse(base).map_err(|_| "Enter a valid endpoint URL.")?;
        if url.scheme() == "http" && url.host_str() == Some("localhost") {
            url.set_host(Some("127.0.0.1"))
                .map_err(|_| "Invalid loopback URL.")?;
        }
        let loopback = url.host_str().is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|addr| addr.is_loopback())
        });
        if url.host().is_none()
            || !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || base.len() > 2048
        {
            return Err("Use HTTPS or a loopback HTTP address. Do not include credentials, query parameters, or fragments in the URL.".into());
        }
        let suffix = match settings.protocol {
            ModelProtocol::OpenAi => "/chat/completions",
            ModelProtocol::Anthropic => "/messages",
        };
        let path = url.path().trim_end_matches('/');
        let path = path.strip_suffix(suffix).unwrap_or(path);
        let root = if path.is_empty() { "/v1" } else { path };
        url.set_path(&format!("{root}/"));
        settings.endpoint = url.as_str().to_owned();
        Ok(url)
    }
}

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

    /// Replaces a saved model's settings. A turn already running finishes
    /// on the old settings; the next turn resumes the same agent session on
    /// the new ones.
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

fn relay_client() -> Result<Client, String> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(150))
        .build()
        .map_err(|_| "Could not initialize the model HTTP client.".into())
}

async fn read_configs(path: &FsPath) -> Result<Vec<CustomModelInput>, String> {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("Could not open custom-model settings.".into()),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file
            .metadata()
            .await
            .map_err(|_| "Could not inspect custom-model settings.")?
            .permissions()
            .mode()
            & 0o077
            != 0
        {
            return Err(
                "custom-models.json must not be accessible by other users (chmod 600).".into(),
            );
        }
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .await
        .map_err(|_| "Could not read custom-model settings.")?;
    serde_json::from_slice(&bytes).map_err(|_| "Custom-model settings are invalid.".into())
}

fn save_configs(
    path: &FsPath,
    models: Vec<CustomModelInput>,
) -> Result<Vec<CustomModelInput>, String> {
    let error = |_| "Could not write custom-model settings.".to_owned();
    let mut file = NamedTempFile::new_in(path.parent().ok_or("Missing settings directory.")?)
        .map_err(error)?;
    serde_json::to_writer_pretty(&mut file, &models)
        .map_err(|_| "Could not encode custom-model settings.")?;
    file.write_all(b"\n").map_err(error)?;
    file.as_file().sync_all().map_err(error)?;
    file.persist(path)
        .map_err(|_| "Could not replace custom-model settings.")?;
    Ok(models)
}

struct OpenCode {
    program: String,
    path: String,
}

impl OpenCode {
    async fn find() -> Result<Self, String> {
        const REQUIRED: &str =
            "Install OpenCode 2.x on the machine running Meridian, then try again.";
        let catalog = Catalog::from_env();
        let binary = catalog.which("opencode").ok_or(REQUIRED)?;
        let mut command = tokio::process::Command::new(&binary);
        command.arg("--version").kill_on_drop(true);
        let response = tokio::time::timeout(Duration::from_secs(5), command.output())
            .await
            .map_err(|_| REQUIRED)?
            .map_err(|_| REQUIRED)?;
        let version = String::from_utf8_lossy(&response.stdout);
        if !response.status.success()
            || !version.split_ascii_whitespace().any(|token| {
                token
                    .trim_start_matches('v')
                    .split_once('.')
                    .is_some_and(|(major, minor)| {
                        major == "2" && minor.as_bytes().first().is_some_and(u8::is_ascii_digit)
                    })
            })
        {
            return Err(REQUIRED.into());
        }
        Ok(Self {
            program: binary.to_string_lossy().into_owned(),
            path: catalog.search_path().to_string_lossy().into_owned(),
        })
    }

    async fn prepare(
        &self,
        input: &CustomModelInput,
        base: Url,
        relay: &Relay,
        address: std::net::SocketAddr,
    ) -> Result<ActiveModel, String> {
        let (driver, storage, route) = self
            .prepare_unregistered(input, base, address, None)
            .await?;
        relay.insert(route).await;
        Ok(ActiveModel {
            driver: Arc::new(driver),
            storage,
        })
    }

    /// A driver for `input` and the relay route it calls. The driver owns
    /// the route, so a session still running on an older profile keeps its
    /// own route until that session is replaced. `storage` carries the agent
    /// sessions over from the driver being replaced.
    async fn prepare_unregistered(
        &self,
        input: &CustomModelInput,
        base: Url,
        address: std::net::SocketAddr,
        storage: Option<Arc<tempfile::TempDir>>,
    ) -> Result<(AcpProvider, Arc<tempfile::TempDir>, Arc<Route>), String> {
        let storage = match storage {
            Some(storage) => storage,
            None => Arc::new(
                tempfile::tempdir().map_err(|_| "Could not isolate the custom agent storage.")?,
            ),
        };
        let route = Arc::new(Route::new(input, base)?);
        let driver = self
            .prepare_driver(input, address, route.clone(), storage.clone())
            .await?;
        Ok((driver, storage, route))
    }

    async fn prepare_driver(
        &self,
        input: &CustomModelInput,
        address: std::net::SocketAddr,
        route: Arc<Route>,
        storage: Arc<tempfile::TempDir>,
    ) -> Result<AcpProvider, String> {
        let settings = &input.settings;
        let config =
            tempfile::tempdir().map_err(|_| "Could not isolate the custom agent configuration.")?;
        let config_path = config.path().join("config").join("opencode");
        tokio::fs::create_dir_all(&config_path)
            .await
            .map_err(|_| "Could not initialize the custom agent configuration.")?;
        let package = match settings.protocol {
            ModelProtocol::OpenAi => "@opencode/ai/providers/openai-compatible",
            ModelProtocol::Anthropic => "@opencode/ai/providers/anthropic",
        };
        let mut profile = json!({
            "model": "meridian-gateway/model",
            "enabled_providers": ["meridian-gateway"],
            "permissions": [
                {"action": "edit", "resource": "*", "effect": "ask"},
                {"action": "shell", "resource": "*", "effect": "ask"},
                {"action": "external_directory", "resource": "*", "effect": "ask"}
            ],
            "providers": {
                "meridian-gateway": {
                    "package": package,
                    "name": settings.name,
                    "env": ["MERIDIAN_RELAY_KEY"],
                    "settings": { "baseURL": format!("http://{address}/{}", route.id), "encoding": "none" },
                    "models": { "model": {
                        "name": settings.name,
                        "modelID": settings.model,
                        "limit": { "context": settings.context_tokens, "output": settings.output_tokens },
                        "tool_call": true
                    } }
                }
            }
        });
        if !settings.reasoning.is_empty() {
            profile["providers"]["meridian-gateway"]["models"]["model"]["variants"] =
                json!(settings.reasoning.variants(settings.protocol));
        }
        tokio::fs::write(config_path.join("opencode.json"), profile.to_string())
            .await
            .map_err(|_| "Could not write the custom agent configuration.")?;
        let mut env = vec![
            ("PATH".into(), self.path.clone()),
            ("MERIDIAN_RELAY_KEY".into(), "local".into()),
            ("OPENCODE_CONFIG_CONTENT".into(), profile.to_string()),
            (
                "OPENCODE_CONFIG".into(),
                config_path
                    .join("opencode.json")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "OPENCODE_CONFIG_DIR".into(),
                config_path.to_string_lossy().into_owned(),
            ),
            ("OPENCODE_DISABLE_PROJECT_CONFIG".into(), "1".into()),
            ("OPENCODE_DISABLE_MODELS_FETCH".into(), "1".into()),
            ("NO_PROXY".into(), "127.0.0.1".into()),
            ("no_proxy".into(), "127.0.0.1".into()),
        ];
        for (variable, path) in [
            ("CONFIG", config.path().join("config")),
            ("DATA", storage.path().join("data")),
            ("CACHE", storage.path().join("cache")),
            ("STATE", storage.path().join("state")),
        ] {
            env.push((
                format!("XDG_{variable}_HOME"),
                path.to_string_lossy().into_owned(),
            ));
        }
        Ok(AcpProvider::new(AcpProviderConfig {
            instance_id: input.id.clone(),
            display_name: settings.name.clone(),
            program: self.program.clone(),
            args: vec!["acp".into()],
            env,
            mcp_servers: json!([]),
        })
        .with_fixed_model(
            "meridian-gateway/model",
            &settings.name,
            !settings.reasoning.is_empty(),
            (config, storage, route),
        ))
    }
}

struct Relay {
    client: Client,
    /// Each route lives as long as a driver profile that calls it.
    routes: Mutex<BTreeMap<String, std::sync::Weak<Route>>>,
}

impl Relay {
    async fn insert(&self, route: Arc<Route>) {
        let mut routes = self.routes.lock().await;
        routes.retain(|_, route| route.strong_count() > 0);
        routes.insert(route.id.clone(), Arc::downgrade(&route));
    }
}

struct Route {
    /// The unguessable path segment the agent's base URL starts with.
    id: String,
    base: Url,
    protocol: ModelProtocol,
    model: String,
    key: Option<HeaderValue>,
    anthropic_bearer: bool,
}

impl Route {
    fn new(input: &CustomModelInput, base: Url) -> Result<Self, String> {
        let settings = &input.settings;
        let key = if input.api_key.is_empty() {
            None
        } else {
            let value = if settings.protocol == ModelProtocol::OpenAi || settings.anthropic_bearer {
                format!("Bearer {}", input.api_key)
            } else {
                input.api_key.clone()
            };
            let mut value = HeaderValue::from_str(&value).map_err(|_| "Invalid API key.")?;
            value.set_sensitive(true);
            Some(value)
        };
        Ok(Self {
            id: Uuid::new_v4().simple().to_string(),
            base,
            protocol: settings.protocol,
            model: settings.model.clone(),
            key,
            anthropic_bearer: settings.anthropic_bearer,
        })
    }

    async fn probe(&self, client: &Client) -> Result<(), String> {
        let (operation, limit) = match self.protocol {
            ModelProtocol::OpenAi => ("chat/completions", "max_completion_tokens"),
            ModelProtocol::Anthropic => ("messages", "max_tokens"),
        };
        let mut payload = json!({
            "model": self.model,
            "messages": [{"role": "user", "content": "Reply with OK."}],
            "stream": false,
        });
        payload[limit] = json!(64);
        let request = |body: &Value| {
            self.request(
                client,
                operation,
                &HeaderMap::new(),
                Bytes::from(body.to_string()),
            )
        };
        let mut response = request(&payload)?
            .send()
            .await
            .map_err(upstream_unreachable)?;
        if self.protocol == ModelProtocol::OpenAi
            && matches!(
                response.status(),
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
            )
        {
            let status = response.status();
            let error = probe_json(response).await;
            if error
                .as_ref()
                .ok()
                .and_then(|body| body.pointer("/error/param"))
                .and_then(Value::as_str)
                != Some(limit)
            {
                return Err(upstream_error(status).1.into());
            }
            payload
                .as_object_mut()
                .expect("probe payload is an object")
                .remove(limit);
            payload["max_tokens"] = json!(64);
            response = request(&payload)?
                .send()
                .await
                .map_err(upstream_unreachable)?;
        }
        if !response.status().is_success() {
            return Err(upstream_error(response.status()).1.into());
        }
        let body = probe_json(response).await?;
        let valid = match self.protocol {
            ModelProtocol::OpenAi => {
                body.pointer("/choices/0/message/role")
                    .and_then(Value::as_str)
                    == Some("assistant")
                    && body
                        .pointer("/choices/0/message/content")
                        .is_some_and(|content| {
                            content.is_string()
                                || (content.is_null()
                                    && body
                                        .pointer("/choices/0/finish_reason")
                                        .and_then(Value::as_str)
                                        == Some("length"))
                        })
            }
            ModelProtocol::Anthropic => {
                body.get("type").and_then(Value::as_str) == Some("message")
                    && body.get("role").and_then(Value::as_str) == Some("assistant")
                    && body.get("content").is_some_and(Value::is_array)
            }
        };
        if !valid || body.get("error").is_some_and(|error| !error.is_null()) {
            return Err(
                "The endpoint did not return a response in the selected API format.".into(),
            );
        }
        Ok(())
    }

    fn request(
        &self,
        client: &Client,
        operation: &str,
        headers: &HeaderMap,
        body: Bytes,
    ) -> Result<reqwest::RequestBuilder, &'static str> {
        let url = self
            .base
            .join(operation)
            .map_err(|_| "Invalid upstream operation.")?;
        let mut request = client
            .post(url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body);
        if let Some(accept) = headers.get(header::ACCEPT) {
            request = request.header(header::ACCEPT, accept);
        }
        if self.protocol == ModelProtocol::Anthropic {
            request = request.header("anthropic-version", "2023-06-01");
            if let Some(beta) = headers.get("anthropic-beta") {
                request = request.header("anthropic-beta", beta);
            }
        }
        if let Some(key) = &self.key {
            let name = if self.protocol == ModelProtocol::Anthropic && !self.anthropic_bearer {
                "x-api-key"
            } else {
                "authorization"
            };
            request = request.header(name, key);
        }
        Ok(request)
    }
}

const INVALID_PROBE: &str = "The endpoint did not return a response in the selected API format.";

async fn probe_json(mut response: reqwest::Response) -> Result<Value, &'static str> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(upstream_unreachable)? {
        if bytes.len() + chunk.len() > 256 * 1024 {
            return Err("The endpoint returned too much data for a connection test.");
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| INVALID_PROBE)
}

fn upstream_unreachable(_: reqwest::Error) -> &'static str {
    "Could not reach the configured model endpoint."
}

fn upstream_error(status: StatusCode) -> (StatusCode, &'static str) {
    match status.as_u16() {
        401 | 403 => (
            status,
            "The endpoint rejected the API key or access to the model.",
        ),
        404 => (status, "The endpoint or configured model was not found."),
        429 => (status, "The endpoint rate limit was reached."),
        300..=399 => (
            StatusCode::BAD_GATEWAY,
            "The endpoint redirected the request. Configure the final URL.",
        ),
        _ => (status, "The endpoint rejected the model request."),
    }
}

async fn forward(
    State(relay): State<Arc<Relay>>,
    Path((id, operation)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(route) = relay
        .routes
        .lock()
        .await
        .get(&id)
        .and_then(|route| route.upgrade())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match (route.protocol, operation.as_str()) {
        (ModelProtocol::OpenAi, "chat/completions")
        | (ModelProtocol::Anthropic, "messages" | "messages/count_tokens") => {}
        _ => return StatusCode::NOT_FOUND.into_response(),
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return failure(StatusCode::BAD_REQUEST, "Invalid model request.");
    };
    if payload.get("model").and_then(Value::as_str) != Some(&route.model) {
        return failure(
            StatusCode::BAD_REQUEST,
            "The agent requested a different model than configured.",
        );
    }
    let request = match route.request(&relay.client, &operation, &headers, body) {
        Ok(request) => request,
        Err(message) => return failure(StatusCode::BAD_GATEWAY, message),
    };
    let upstream = match request.send().await {
        Ok(upstream) => upstream,
        Err(error) => return failure(StatusCode::BAD_GATEWAY, upstream_unreachable(error)),
    };
    let status = upstream.status();
    if !status.is_success() {
        let (status, message) = upstream_error(status);
        return failure(status, message);
    }
    let content_type = upstream.headers().get(header::CONTENT_TYPE).cloned();
    let mut response = (status, Body::from_stream(upstream.bytes_stream())).into_response();
    if let Some(content_type) = content_type {
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, content_type);
    }
    response
}

fn failure(status: StatusCode, message: &'static str) -> Response {
    (
        status,
        Json(json!({"type": "error", "error": {"type": "api_error", "message": message}})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn model(endpoint: &str) -> CustomModelInput {
        CustomModelInput {
            id: "team-coder".into(),
            settings: CustomModelSettings {
                name: "Team Coder".into(),
                model: "vendor/model".into(),
                endpoint: endpoint.into(),
                context_tokens: 32768,
                output_tokens: 4096,
                ..CustomModelSettings::default()
            },
            ..CustomModelInput::default()
        }
    }

    #[test]
    fn normalizes_supported_endpoint_forms() {
        for (protocol, input, base) in [
            (
                ModelProtocol::OpenAi,
                " https://models.example ",
                "https://models.example/v1/",
            ),
            (
                ModelProtocol::OpenAi,
                "https://models.example/gateway/v1/chat/completions/",
                "https://models.example/gateway/v1/",
            ),
            (
                ModelProtocol::Anthropic,
                "http://localhost:4000/v1/messages",
                "http://127.0.0.1:4000/v1/",
            ),
            (
                ModelProtocol::Anthropic,
                "http://[::1]:4000",
                "http://[::1]:4000/v1/",
            ),
        ] {
            let mut input = model(input);
            input.settings.protocol = protocol;
            assert_eq!(input.validate().unwrap().as_str(), base);
            assert_eq!(input.validate().unwrap().as_str(), base);
        }
    }

    #[test]
    fn rejects_invalid_endpoints_ids_and_limits() {
        for endpoint in [
            "http://models.example/v1",
            "file:///v1",
            "https://user:password@models.example",
            "https://models.example?key=value",
            "https://models.example#fragment",
        ] {
            assert!(model(endpoint).validate().is_err(), "{endpoint}");
        }
        let mut input = model("https://models.example");
        for id in [
            "",
            "Team-Coder",
            "1team",
            "team/coder",
            "replay",
            "opencode",
        ] {
            input.id = id.into();
            assert!(input.validate().is_err(), "{id}");
        }
        input.id = "team-coder".into();
        for (context, output) in [(4096, 4096), (32768, 0), (10_000_001, 4096)] {
            input.settings.context_tokens = context;
            input.settings.output_tokens = output;
            assert!(input.validate().is_err(), "{context}, {output}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn settings_are_owner_only_even_after_replacement() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("custom-models.json");
        assert!(read_configs(&path).await.unwrap().is_empty());
        let mut input = model("https://models.example");
        input.api_key = Uuid::new_v4().to_string();
        save_configs(&path, vec![input.clone()]).unwrap();
        let saved = read_configs(&path).await.unwrap();
        assert!(saved[0].api_key == input.api_key);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_configs(&path).await.is_err());
        input.api_key.clear();
        save_configs(&path, vec![input]).unwrap();
        assert!(read_configs(&path).await.unwrap()[0].api_key.is_empty());
    }

    #[test]
    fn legacy_settings_have_no_reasoning_and_choice_ids_are_validated() {
        let mut input: CustomModelInput = serde_json::from_value(json!({
            "id": "old-model", "name": "Old Model", "model": "vendor/model",
            "endpoint": "https://models.example", "protocol": "open_ai",
            "context_tokens": 32768, "output_tokens": 4096,
        }))
        .unwrap();
        assert!(input.validate().is_ok());
        assert!(
            input
                .settings
                .reasoning
                .variants(input.settings.protocol)
                .is_empty()
        );
        for effort in [
            vec!["default"],
            vec!["low", " low "],
            vec!["#bad"],
            vec![""],
        ] {
            input.settings.reasoning.effort = effort.into_iter().map(str::to_owned).collect();
            assert!(input.validate().is_err());
        }
        input.settings.reasoning.effort = vec!["vendor_deep".into()];
        input.settings.reasoning.budgets = vec![2048];
        assert!(input.validate().is_err());
        input.settings.protocol = ModelProtocol::Anthropic;
        for budgets in [vec![1023], vec![4096], vec![2048, 2048]] {
            input.settings.reasoning.budgets = budgets;
            assert!(input.validate().is_err());
        }
        input.settings.reasoning.effort = vec!["budget-2048".into()];
        input.settings.reasoning.budgets = vec![2048];
        assert!(input.validate().is_err());
        input.settings.reasoning.effort = vec!["high".into()];
        input.settings.reasoning.budgets = vec![1024, 4095];
        assert!(input.validate().is_ok());
    }

    #[tokio::test]
    async fn relay_checks_route_and_model_and_does_not_follow_redirects() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let credential = format!("Bearer {}", Uuid::new_v4());
            let upstream_credential = credential.clone();
            let calls = Arc::new(AtomicUsize::new(0));
            let upstream_calls = calls.clone();
            let app = Router::new()
                .route(
                    "/v1/messages",
                    post(move |headers: HeaderMap| async move {
                        let call = upstream_calls.fetch_add(1, Ordering::Relaxed);
                        assert!(
                            headers
                                .get(header::AUTHORIZATION)
                                .and_then(|v| v.to_str().ok())
                                == Some(upstream_credential.as_str())
                        );
                        assert!(!headers.contains_key("x-api-key"));
                        assert_eq!(headers["anthropic-version"], "2023-06-01");
                        if call == 0 {
                            (StatusCode::UNAUTHORIZED, upstream_credential).into_response()
                        } else {
                            (
                                StatusCode::TEMPORARY_REDIRECT,
                                [(header::LOCATION, "/redirected")],
                            )
                                .into_response()
                        }
                    }),
                )
                .route(
                    "/redirected",
                    post({
                        let calls = calls.clone();
                        move || async move {
                            calls.fetch_add(1, Ordering::Relaxed);
                            StatusCode::OK
                        }
                    }),
                );
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            let address = listener.local_addr().unwrap();
            let upstream = tokio::spawn(axum::serve(listener, app).into_future());
            let route = |id: &str| {
                Arc::new(Route {
                    id: id.into(),
                    base: Url::parse(&format!("http://{address}/v1/")).unwrap(),
                    protocol: ModelProtocol::Anthropic,
                    model: "vendor/model".into(),
                    key: Some(HeaderValue::from_str(&credential).unwrap()),
                    anthropic_bearer: true,
                })
            };
            let relay = Arc::new(Relay {
                client: relay_client().unwrap(),
                routes: Mutex::default(),
            });
            let configured = route("configured");
            relay.insert(configured.clone()).await;
            let call = |id: &'static str, operation: &'static str, model: &'static str| {
                let headers = HeaderMap::from_iter([(
                    header::AUTHORIZATION,
                    HeaderValue::from_static("local-placeholder"),
                )]);
                forward(
                    State(relay.clone()),
                    Path((id.into(), operation.into())),
                    headers,
                    Bytes::from(json!({"model": model}).to_string()),
                )
            };
            for (id, operation, model, status) in [
                ("wrong", "messages", "vendor/model", StatusCode::NOT_FOUND),
                (
                    "configured",
                    "chat/completions",
                    "vendor/model",
                    StatusCode::NOT_FOUND,
                ),
                ("configured", "messages", "wrong", StatusCode::BAD_REQUEST),
                (
                    "configured",
                    "messages",
                    "vendor/model",
                    StatusCode::UNAUTHORIZED,
                ),
                (
                    "configured",
                    "messages",
                    "vendor/model",
                    StatusCode::BAD_GATEWAY,
                ),
            ] {
                let response = call(id, operation, model).await;
                assert_eq!(response.status(), status);
                let body = axum::body::to_bytes(response.into_body(), 2048)
                    .await
                    .unwrap();
                assert!(!String::from_utf8_lossy(&body).contains(&credential));
            }
            assert_eq!(calls.load(Ordering::Relaxed), 2);

            // An edited model's driver owns a new route. The old route keeps
            // answering while something still holds it, then stops.
            let replacement = route("replacement");
            relay.insert(replacement.clone()).await;
            assert_eq!(
                call("configured", "messages", "vendor/model")
                    .await
                    .status(),
                StatusCode::BAD_GATEWAY
            );
            drop(configured);
            assert_eq!(
                call("configured", "messages", "vendor/model")
                    .await
                    .status(),
                StatusCode::NOT_FOUND
            );
            // The next insert forgets routes nothing holds any more.
            relay.insert(route("next")).await;
            assert_eq!(
                relay.routes.lock().await.keys().collect::<Vec<_>>(),
                ["next", "replacement"]
            );
            assert_eq!(calls.load(Ordering::Relaxed), 3);
            upstream.abort();
        })
        .await
        .expect("loopback relay test did not settle");
    }
}
