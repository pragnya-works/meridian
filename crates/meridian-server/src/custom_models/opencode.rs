use super::ActiveModel;
use super::relay::{Relay, Route};
use super::settings::{CustomModelInput, ModelProtocol};
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::catalog::Catalog;
use reqwest::Url;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

pub(super) struct OpenCode {
    program: String,
    pub(super) path: String,
}

impl OpenCode {
    pub(super) async fn find() -> Result<Self, String> {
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

    pub(super) async fn prepare(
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

    pub(super) async fn prepare_unregistered(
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
