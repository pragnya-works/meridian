#[cfg(test)]
mod tests;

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
