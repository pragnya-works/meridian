//! Host-owned agent catalog.
//!
//! `providers.json` is the durable record. While Meridian is running this
//! service is the only writer, and it registers or retires drivers to match
//! that file without restarting the process. Agents pinned with `--acp` are
//! left untouched for the rest of the launch.

use meridian_provider::ProviderRegistry;
use meridian_provider::acp::AcpProviderConfig;
use meridian_provider::agents::{
    self, AgentDraft, AgentInventory, AgentProbe, AgentProbeInput, LaunchAgent,
};
use meridian_provider::catalog::{Catalog, Protocol, ProvidersFile};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;

pub struct Agents {
    path: PathBuf,
    registry: ProviderRegistry,
    catalog: Catalog,
    inner: Mutex<State>,
}

struct State {
    file: ProvidersFile,
    /// Fingerprint of the driver currently registered for an id this service owns.
    managed: HashMap<String, String>,
    launches: BTreeMap<String, LaunchAgent>,
}

impl Agents {
    pub async fn open(path: PathBuf, registry: ProviderRegistry) -> Result<Self, String> {
        Self::open_with(path, registry, Catalog::from_env()).await
    }

    pub(crate) async fn open_with(
        path: PathBuf,
        registry: ProviderRegistry,
        catalog: Catalog,
    ) -> Result<Self, String> {
        let file = read_file(&path).await?;
        let managed = adopted(&catalog, &registry, &file);
        Ok(Self {
            path,
            registry,
            catalog,
            inner: Mutex::new(State {
                file,
                managed,
                launches: BTreeMap::new(),
            }),
        })
    }

    pub async fn protect(&self, launches: Vec<LaunchAgent>) {
        let mut state = self.inner.lock().await;
        for launch in launches {
            state.managed.remove(&launch.id);
            state.launches.insert(launch.id.clone(), launch);
        }
    }

    pub async fn list(&self) -> AgentInventory {
        let state = self.inner.lock().await;
        self.view(&state)
    }

    pub async fn reload(&self) -> Result<AgentInventory, String> {
        // The read stays inside the lock. A save holds the same lock across
        // its write, so a reload that waited cannot apply a snapshot older
        // than that write. Reading first would let the reload overwrite the
        // newer settings, and the next save would persist the stale copy.
        let mut state = self.inner.lock().await;
        let file = read_file(&self.path).await?;
        self.reconcile(&mut state, &file);
        state.file = file;
        Ok(self.view(&state))
    }

    pub async fn save(&self, mut draft: AgentDraft) -> Result<AgentInventory, String> {
        let mut state = self.inner.lock().await;
        let launches = state.launches.keys().cloned().collect();
        agents::prepare_draft(&mut draft, &launches)?;
        self.ensure_id_available(&state, &draft.id)?;
        let mut file = state.file.clone();
        agents::insert_agent(&mut file, &draft)?;
        persist(&self.path, &file).await?;
        self.reconcile(&mut state, &file);
        state.file = file;
        Ok(self.view(&state))
    }

    pub async fn set_enabled(&self, id: &str, enabled: bool) -> Result<AgentInventory, String> {
        let mut state = self.inner.lock().await;
        if state.launches.contains_key(id) {
            return Err("This agent was added with --acp for this launch. Restart without that flag to manage it here.".into());
        }
        if enabled {
            self.ensure_installed(&state, id)?;
        }
        let mut file = state.file.clone();
        agents::set_enabled(&mut file, id, enabled)?;
        persist(&self.path, &file).await?;
        self.reconcile(&mut state, &file);
        state.file = file;
        Ok(self.view(&state))
    }

    pub async fn remove(&self, id: &str) -> Result<AgentInventory, String> {
        let mut state = self.inner.lock().await;
        if state.launches.contains_key(id) {
            return Err("This agent was added with --acp for this launch. Restart without that flag to manage it here.".into());
        }
        let mut file = state.file.clone();
        agents::remove_agent(&mut file, id)?;
        persist(&self.path, &file).await?;
        self.reconcile(&mut state, &file);
        state.file = file;
        Ok(self.view(&state))
    }

    pub fn probe(&self, input: &AgentProbeInput) -> Result<AgentProbe, String> {
        agents::probe(&self.catalog, input)
    }

    /// Enable uses the command Meridian already knows. A missing binary is not
    /// something the user can fill in here.
    fn ensure_installed(&self, state: &State, id: &str) -> Result<(), String> {
        if let Some(provider) = state
            .file
            .providers
            .iter()
            .find(|provider| provider.id == id)
            && self.catalog.which(&provider.command).is_none()
        {
            let name = provider.name.clone().unwrap_or_else(|| provider.id.clone());
            return Err(format!("{name} is not installed on this machine."));
        }
        if state
            .file
            .providers
            .iter()
            .any(|provider| provider.id == id)
        {
            return Ok(());
        }
        if let Some(preset) = meridian_provider::catalog::PRESETS
            .iter()
            .find(|preset| preset.id == id)
            && self.catalog.resolve_preset(preset).command.is_none()
        {
            return Err(format!("{} is not installed on this machine.", preset.name));
        }
        Ok(())
    }

    fn ensure_id_available(&self, state: &State, id: &str) -> Result<(), String> {
        if state
            .file
            .providers
            .iter()
            .any(|provider| provider.id == id)
            || meridian_provider::catalog::PRESETS
                .iter()
                .any(|preset| preset.id == id)
        {
            return Ok(());
        }
        if self.registry.get(id).is_ok() {
            return Err("This ID is already used by another provider.".into());
        }
        Ok(())
    }

    fn view(&self, state: &State) -> AgentInventory {
        agents::inventory(
            &self.catalog,
            &state.file,
            &state.launches.values().cloned().collect::<Vec<_>>(),
            exposure_warning(&self.path, &state.file),
        )
    }

    /// Registers drivers the file asks for and retires ones it no longer does.
    /// An unchanged launch keeps its process so a running session is not reset.
    fn reconcile(&self, state: &mut State, file: &ProvidersFile) {
        let mut next = HashMap::new();
        for agent in self.catalog.resolve_all(file) {
            if state.launches.contains_key(&agent.id) {
                continue;
            }
            let Some(config) = self.catalog.acp_config(&agent, file) else {
                continue;
            };
            let Some(driver) = self.catalog.driver(&agent, file) else {
                continue;
            };
            let fingerprint = fingerprint(&config, agent.protocol);
            let unchanged = state.managed.get(&agent.id) == Some(&fingerprint)
                && self.registry.get(&agent.id).is_ok();
            if !unchanged {
                self.registry.clone().register(driver);
            }
            next.insert(agent.id, fingerprint);
        }
        for id in state.managed.keys() {
            if !next.contains_key(id) && !state.launches.contains_key(id) {
                self.registry.clone().unregister(id);
            }
        }
        state.managed = next;
    }
}

fn adopted(
    catalog: &Catalog,
    registry: &ProviderRegistry,
    file: &ProvidersFile,
) -> HashMap<String, String> {
    let mut managed = HashMap::new();
    for agent in catalog.resolve_all(file) {
        if registry.get(&agent.id).is_err() {
            continue;
        }
        if let Some(config) = catalog.acp_config(&agent, file) {
            managed.insert(agent.id, fingerprint(&config, agent.protocol));
        }
    }
    managed
}

fn fingerprint(config: &AcpProviderConfig, protocol: Protocol) -> String {
    let protocol = match protocol {
        Protocol::Acp => "acp",
        Protocol::CodexAppServer => "codex-app-server",
    };
    format!(
        "{}\n{}\n{}\n{}\n{}\n{protocol}",
        config.display_name,
        config.program,
        config.args.join("\n"),
        config
            .env
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("\n"),
        config.mcp_servers
    )
}

fn exposure_warning(path: &Path, file: &ProvidersFile) -> Option<String> {
    let secrets = file
        .providers
        .iter()
        .any(|provider| provider.env.values().any(|value| !value.is_empty()));
    if !secrets {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path).ok()?.permissions().mode();
        if mode & 0o077 != 0 {
            return Some(
                "providers.json is readable by other accounts. The next save limits it to your user."
                    .into(),
            );
        }
    }
    let _ = (path, file);
    None
}

async fn read_file(path: &Path) -> Result<ProvidersFile, String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let file = ProvidersFile::load(&path)?;
        agents::check_file(&file)?;
        Ok(file)
    })
    .await
    .map_err(|_| "Could not read agent settings.".to_owned())?
}

async fn persist(path: &Path, file: &ProvidersFile) -> Result<(), String> {
    let path = path.to_path_buf();
    let file = file.clone();
    tokio::task::spawn_blocking(move || write_file(&path, &file))
        .await
        .map_err(|_| "Could not save agent settings.".to_owned())?
}

fn write_file(path: &Path, file: &ProvidersFile) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or("Missing settings directory.")?;
    std::fs::create_dir_all(parent).map_err(|_| "Could not create the settings directory.")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|_| "Could not write agent settings.".to_owned())?;
    {
        let handle = temporary.as_file_mut();
        serde_json::to_writer_pretty(&mut *handle, file)
            .map_err(|_| "Could not encode agent settings.")?;
        handle
            .write_all(b"\n")
            .map_err(|_| "Could not write agent settings.")?;
        handle
            .flush()
            .map_err(|_| "Could not write agent settings.")?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|_| "Could not protect agent settings.")?;
    }
    temporary
        .as_file()
        .sync_all()
        .map_err(|_| "Could not write agent settings.")?;
    temporary
        .persist(path)
        .map_err(|_| "Could not replace agent settings.".to_owned())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
    use meridian_provider::agents::{AgentDraft, AgentOrigin};
    use serde_json::Value;
    use std::sync::Arc;

    fn expect_err<T, E: std::fmt::Display>(result: Result<T, E>) -> E {
        match result {
            Err(error) => error,
            Ok(_) => panic!("expected an error"),
        }
    }

    fn executable(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    async fn open(dir: &Path, registry: ProviderRegistry) -> Agents {
        Agents::open_with(
            dir.join("providers.json"),
            registry,
            Catalog::new(Some(dir.as_os_str().to_owned()), Some(dir)),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn save_registers_updates_keep_the_process_and_removal_restores_a_preset() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "goose");
        let program = executable(dir.path(), "my-agent");
        let registry = ProviderRegistry::default();
        let agents = open(dir.path(), registry.clone()).await;

        let saved = agents
            .save(AgentDraft {
                id: "mine".into(),
                name: "Mine".into(),
                command: program.display().to_string(),
                args: vec!["acp".into()],
                env: BTreeMap::from([("TOKEN".into(), "secret-value".into())]),
                mcp_servers: vec![serde_json::json!({"token": "mcp-token"})],
                ..AgentDraft::default()
            })
            .await
            .unwrap();
        let saved_body = serde_json::to_string(&saved).unwrap();
        assert!(!saved_body.contains("secret-value"));
        assert!(!saved_body.contains("mcp-token"));
        assert!(
            saved
                .agents
                .iter()
                .any(|agent| agent.id == "mine" && agent.ready)
        );
        assert!(saved.warning.is_none());
        let first = registry.get("mine").unwrap();
        assert_eq!(first.descriptor().display_name, "Mine");

        let again = agents
            .save(AgentDraft {
                id: "mine".into(),
                name: "Mine".into(),
                command: program.display().to_string(),
                args: vec!["acp".into()],
                env: BTreeMap::from([("TOKEN".into(), "secret-value".into())]),
                mcp_servers: vec![serde_json::json!({"token": "mcp-token"})],
                ..AgentDraft::default()
            })
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&first, &registry.get("mine").unwrap()));
        let again_body = serde_json::to_string(&again).unwrap();
        assert!(!again_body.contains("secret-value"));
        assert!(!again_body.contains("mcp-token"));
        assert!(!format!("{again:?}").contains("secret-value"));
        assert!(!format!("{again:?}").contains("mcp-token"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("providers.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
            std::fs::set_permissions(
                dir.path().join("providers.json"),
                std::fs::Permissions::from_mode(0o644),
            )
            .unwrap();
            let exposed = agents.list().await;
            let exposed_body = serde_json::to_string(&exposed).unwrap();
            assert!(!exposed_body.contains("secret-value"));
            assert!(!exposed_body.contains("mcp-token"));
            let warning = exposed.warning.unwrap();
            assert!(warning.contains("other accounts"));
            assert!(!warning.contains("secret-value"));
            assert!(!warning.contains("mcp-token"));
        }
        let stored = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
        assert!(stored.contains("secret-value"));
        assert!(stored.contains("mcp-token"));

        agents
            .save(AgentDraft {
                id: "mine".into(),
                name: "Mine renamed".into(),
                command: program.display().to_string(),
                args: vec!["acp".into(), "--verbose".into()],
                ..AgentDraft::default()
            })
            .await
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &registry.get("mine").unwrap()));
        assert_eq!(
            registry.get("mine").unwrap().descriptor().display_name,
            "Mine renamed"
        );

        agents.set_enabled("mine", false).await.unwrap();
        assert!(registry.get("mine").is_err());
        agents.set_enabled("goose", false).await.unwrap();
        agents.reload().await.unwrap();
        assert!(registry.get("goose").is_err());
        agents.set_enabled("goose", true).await.unwrap();
        assert_eq!(
            registry.get("goose").unwrap().descriptor().display_name,
            "Goose"
        );

        agents.remove("mine").await.unwrap();
        assert!(registry.get("mine").is_err());
        let file = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
        assert!(!file.contains("secret-value"));
        assert!(!file.contains("mcp-token"));
    }

    #[tokio::test]
    async fn reload_waits_for_an_in_flight_save() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "goose");
        let registry = ProviderRegistry::default();
        let agents = Arc::new(open(dir.path(), registry.clone()).await);
        let writer = Arc::clone(&agents);
        let reader = Arc::clone(&agents);
        let written = tokio::spawn(async move {
            for enabled in [true, false, true, false, true, false] {
                writer.set_enabled("goose", enabled).await.unwrap();
            }
        });
        let read = tokio::spawn(async move {
            for _ in 0..6 {
                reader.reload().await.unwrap();
            }
        });
        written.await.unwrap();
        read.await.unwrap();
        let file = std::fs::read_to_string(dir.path().join("providers.json")).unwrap();
        let disabled = file.contains("\"goose\"");
        let view = agents.list().await;
        let enabled = view
            .agents
            .iter()
            .find(|agent| agent.id == "goose")
            .unwrap()
            .enabled;
        assert_eq!(enabled, !disabled);
        assert_eq!(registry.get("goose").is_ok(), enabled);
    }

    #[tokio::test]
    async fn a_launch_flag_is_not_replaced_or_removed() {
        let dir = tempfile::tempdir().unwrap();
        let program = executable(dir.path(), "my-agent");
        let registry = ProviderRegistry::default();
        registry
            .clone()
            .register(Arc::new(AcpProvider::new(AcpProviderConfig {
                instance_id: "mine".into(),
                display_name: "From flag".into(),
                program: program.display().to_string(),
                args: vec!["from-flag".into()],
                env: vec![],
                mcp_servers: Value::Array(vec![]),
            })));
        let agents = open(dir.path(), registry.clone()).await;
        agents
            .protect(vec![LaunchAgent {
                id: "mine".into(),
                name: "From flag".into(),
                command: program.display().to_string(),
                args: vec!["from-flag".into()],
            }])
            .await;
        let error = agents
            .save(AgentDraft {
                id: "mine".into(),
                name: "From file".into(),
                command: program.display().to_string(),
                args: vec!["from-file".into()],
                ..AgentDraft::default()
            })
            .await
            .unwrap_err();
        assert!(error.contains("--acp"));
        assert!(!error.contains("from-file"));
        registry
            .clone()
            .register(Arc::new(AcpProvider::new(AcpProviderConfig {
                instance_id: "mine".into(),
                display_name: "From flag".into(),
                program: program.display().to_string(),
                args: vec!["from-flag".into()],
                env: vec![],
                mcp_servers: Value::Array(vec![]),
            })));
        let pinned = registry.get("mine").unwrap();
        agents.reload().await.unwrap();
        assert!(Arc::ptr_eq(&pinned, &registry.get("mine").unwrap()));
        let error = agents.set_enabled("mine", false).await.unwrap_err();
        assert!(error.contains("--acp"));
        assert!(!error.contains("from-file"));
        let listed = agents.list().await;
        let mine = listed
            .agents
            .iter()
            .find(|agent| agent.id == "mine")
            .unwrap();
        assert_eq!(mine.origin, AgentOrigin::Launch);
        assert!(!mine.editable);
    }

    #[tokio::test]
    async fn corrupt_and_duplicate_files_are_refused_without_being_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        std::fs::write(&path, "{").unwrap();
        let error = expect_err(Agents::open(path.clone(), ProviderRegistry::default()).await);
        assert!(error.contains("invalid provider config"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");

        std::fs::write(
            &path,
            r#"{"providers":[{"id":"mine","command":"agent"},{"id":"mine","command":"other"}]}"#,
        )
        .unwrap();
        let error = expect_err(Agents::open(path.clone(), ProviderRegistry::default()).await);
        assert!(error.contains("more than once"));
        assert!(std::fs::read_to_string(&path).unwrap().contains("other"));
    }

    #[tokio::test]
    async fn another_providers_id_cannot_be_taken() {
        let dir = tempfile::tempdir().unwrap();
        let registry = ProviderRegistry::default();
        registry
            .clone()
            .register(Arc::new(AcpProvider::new(AcpProviderConfig {
                instance_id: "custom-model".into(),
                display_name: "Custom model".into(),
                program: "opencode".into(),
                args: vec![],
                env: vec![],
                mcp_servers: Value::Array(vec![]),
            })));
        let agents = open(dir.path(), registry).await;
        let error = agents
            .save(AgentDraft {
                id: "custom-model".into(),
                name: "Taken".into(),
                command: "agent".into(),
                ..AgentDraft::default()
            })
            .await
            .unwrap_err();
        assert!(error.contains("already used"));
        assert!(!dir.path().join("providers.json").exists());
    }

    #[tokio::test]
    async fn enabling_a_missing_agent_does_not_write_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let agents = open(dir.path(), ProviderRegistry::default()).await;
        let error = agents.set_enabled("claude", true).await.unwrap_err();
        assert!(error.contains("not installed"));
        assert!(!error.contains("claude-agent-acp"));
        assert!(!dir.path().join("providers.json").exists());
    }
}
