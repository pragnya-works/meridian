mod inventory;
#[cfg(test)]
mod tests;
mod validation;

use crate::catalog::{Catalog, CustomProvider, PRESETS, Protocol, ProvidersFile};
use inventory::describe_check;
pub use inventory::inventory;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
pub use validation::{check_file, prepare_draft, slug_id, split_command_line};
use validation::{validate_args, validate_command};

pub const MAX_CUSTOM_AGENTS: usize = 64;
pub const MAX_ID_LEN: usize = 64;
const MAX_NAME_CHARS: usize = 128;
const MAX_NAME_BYTES: usize = 512;
const MAX_COMMAND_LEN: usize = 4096;
const MAX_ARGS: usize = 64;
const MAX_ARG_LEN: usize = 4096;
const MAX_ENV: usize = 64;
const MAX_ENV_KEY: usize = 128;
const MAX_ENV_VALUE: usize = 8192;
const MAX_MCP_SERVERS: usize = 32;
const MAX_MCP_BYTES: usize = 64 * 1024;
const MAX_DISABLED: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentOrigin {
    Preset,
    Custom,
    Override,
    Launch,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecord {
    pub id: String,
    pub name: String,
    pub origin: AgentOrigin,
    pub protocol: Protocol,
    pub enabled: bool,
    pub ready: bool,
    pub status: String,
    pub command: String,
    pub args: Vec<String>,
    pub install_hint: String,
    pub resolved_path: Option<String>,
    pub editable: bool,
    pub removable: bool,
}

impl std::fmt::Debug for AgentRecord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentRecord")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("origin", &self.origin)
            .field("protocol", &self.protocol)
            .field("enabled", &self.enabled)
            .field("ready", &self.ready)
            .field("status", &self.status)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("install_hint", &self.install_hint)
            .field("resolved_path", &self.resolved_path)
            .field("editable", &self.editable)
            .field("removable", &self.removable)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchAgent {
    pub id: String,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInventory {
    pub agents: Vec<AgentRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentDraft {
    pub id: String,
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default)]
    pub mcp_servers: Vec<Value>,
}

fn enabled_by_default() -> bool {
    true
}

impl std::fmt::Debug for AgentDraft {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentDraft")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .field("protocol", &self.protocol)
            .field("enabled", &self.enabled)
            .field("mcp_servers", &self.mcp_servers.len())
            .finish()
    }
}

impl Default for AgentDraft {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            protocol: Protocol::Acp,
            enabled: true,
            mcp_servers: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProbeInput {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProbe {
    pub resolved_path: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAgentEnabled {
    pub id: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveAgent {
    pub id: String,
}

pub fn probe(catalog: &Catalog, input: &AgentProbeInput) -> Result<AgentProbe, String> {
    let command = input.command.trim();
    validate_command(command)?;
    validate_args(&input.args)?;
    Ok(describe_check(catalog.diagnose(command), command))
}

pub fn insert_agent(file: &mut ProvidersFile, draft: &AgentDraft) -> Result<(), String> {
    let updating = file
        .providers
        .iter()
        .any(|provider| provider.id == draft.id);
    if !updating && file.providers.len() >= MAX_CUSTOM_AGENTS {
        return Err(format!(
            "You can save up to {MAX_CUSTOM_AGENTS} agents. Remove one to add another."
        ));
    }
    let provider = CustomProvider {
        id: draft.id.clone(),
        name: Some(draft.name.clone()),
        command: draft.command.clone(),
        args: draft.args.clone(),
        env: draft.env.clone(),
        mcp_servers: draft.mcp_servers.clone(),
        protocol: draft.protocol,
        enabled: draft.enabled,
    };
    if let Some(existing) = file
        .providers
        .iter_mut()
        .find(|provider| provider.id == draft.id)
    {
        *existing = provider;
    } else {
        file.providers.push(provider);
    }
    Ok(())
}

pub fn remove_agent(file: &mut ProvidersFile, id: &str) -> Result<(), String> {
    let before = file.providers.len();
    file.providers.retain(|provider| provider.id != id);
    if file.providers.len() == before {
        if PRESETS.iter().any(|preset| preset.id == id) {
            return Err(
                "Built-in agents stay in the list. Turn this one off instead of removing it."
                    .into(),
            );
        }
        return Err("This agent is not saved on this machine.".into());
    }
    Ok(())
}

pub fn set_enabled(file: &mut ProvidersFile, id: &str, enabled: bool) -> Result<(), String> {
    if let Some(provider) = file.providers.iter_mut().find(|provider| provider.id == id) {
        provider.enabled = enabled;
        return Ok(());
    }
    if PRESETS.iter().any(|preset| preset.id == id) {
        file.disabled.retain(|disabled| disabled != id);
        if !enabled {
            if file.disabled.len() >= MAX_DISABLED {
                return Err("Too many agents are turned off.".into());
            }
            file.disabled.push(id.to_owned());
        }
        return Ok(());
    }
    Err("This agent is not saved on this machine.".into())
}
