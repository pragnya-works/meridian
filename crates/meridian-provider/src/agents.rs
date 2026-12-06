//! User-managed agents.
//!
//! The functions here only validate a draft and update [`ProvidersFile`].
//! They do not read the disk or spawn a process. The server persists the
//! file and reconciles the live provider registry.

use crate::catalog::{Catalog, CommandCheck, CustomProvider, PRESETS, Protocol, ProvidersFile};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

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
    pub env: BTreeMap<String, String>,
    pub mcp_servers: Vec<Value>,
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
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .field("mcp_servers", &self.mcp_servers.len())
            .field("install_hint", &self.install_hint)
            .field("resolved_path", &self.resolved_path)
            .field("editable", &self.editable)
            .field("removable", &self.removable)
            .finish()
    }
}

/// An agent registered for this process only, from `--acp`.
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

/// A create or update. Environment values are accepted and stored, and
/// [`Debug`] prints only their names.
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

/// A stable id derived from a display name. Empty when the name has no
/// usable characters.
pub fn slug_id(name: &str) -> String {
    let mut slug = String::new();
    let mut hyphen = false;
    for character in name.chars() {
        let lower = character.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            if slug.len() == MAX_ID_LEN {
                break;
            }
            slug.push(lower);
            hyphen = false;
        } else if !slug.is_empty() && !hyphen && slug.len() + 1 < MAX_ID_LEN {
            slug.push('-');
            hyphen = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

/// Splits one command line into a program and arguments.
///
/// Single quotes are literal. Double quotes and backslashes follow the usual
/// shell rules closely enough to paste `my-agent acp --name "My agent"`.
pub fn split_command_line(input: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut characters = input.chars().peekable();
    let mut single = false;
    let mut double = false;
    let mut token = false;
    while let Some(character) = characters.next() {
        match character {
            '\\' if !single => match characters.next() {
                Some(escaped) if escaped.is_control() => {
                    return Err(
                        "The command line contains an unsupported control character.".into(),
                    );
                }
                Some(escaped) => {
                    current.push(escaped);
                    token = true;
                }
                None => {
                    return Err("A trailing backslash has nothing to escape.".into());
                }
            },
            '\'' if !double => {
                single = !single;
                token = true;
            }
            '"' if !single => {
                double = !double;
                token = true;
            }
            character if character.is_whitespace() && !single && !double => {
                if token {
                    push_part(&mut parts, &mut current)?;
                    token = false;
                }
            }
            character if character.is_control() => {
                return Err("The command line contains an unsupported control character.".into());
            }
            character => {
                current.push(character);
                token = true;
            }
        }
    }
    if single || double {
        return Err("Close the open quote in the command line.".into());
    }
    if token {
        push_part(&mut parts, &mut current)?;
    }
    if parts.is_empty() {
        return Err("Enter a command.".into());
    }
    Ok(parts)
}

fn push_part(parts: &mut Vec<String>, current: &mut String) -> Result<(), String> {
    if parts.len() == MAX_ARGS + 1 {
        return Err(format!(
            "Use at most {MAX_ARGS} arguments after the program."
        ));
    }
    parts.push(std::mem::take(current));
    Ok(())
}

/// Rejects a file that cannot be applied unambiguously.
pub fn check_file(file: &ProvidersFile) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    if file.providers.len() > MAX_CUSTOM_AGENTS {
        return Err(format!(
            "providers.json has more than {MAX_CUSTOM_AGENTS} agents. Remove some before Meridian can manage them."
        ));
    }
    for provider in &file.providers {
        if provider.id.is_empty()
            || provider.id.len() > 256
            || provider.id.chars().any(char::is_control)
            || provider.command.chars().any(char::is_control)
        {
            return Err("providers.json contains an agent Meridian cannot read.".into());
        }
        if !seen.insert(provider.id.clone()) {
            return Err(format!(
                "providers.json lists “{}” more than once. Keep a single entry for that id.",
                provider.id
            ));
        }
    }
    Ok(())
}

/// Trims the draft and rejects anything the host should not store.
pub fn prepare_draft(draft: &mut AgentDraft, launches: &BTreeSet<String>) -> Result<(), String> {
    draft.id = draft.id.trim().to_owned();
    draft.name = draft.name.trim().to_owned();
    draft.command = draft.command.trim().to_owned();
    draft.args.retain(|arg| !arg.is_empty());
    let mut env = BTreeMap::new();
    for (key, value) in std::mem::take(&mut draft.env) {
        let key = key.trim().to_owned();
        if key.is_empty() && value.is_empty() {
            continue;
        }
        if env.contains_key(&key) {
            return Err(env_duplicate(&key));
        }
        env.insert(key, value);
    }
    draft.env = env;
    validate_draft(draft, launches)
}

fn validate_draft(draft: &AgentDraft, launches: &BTreeSet<String>) -> Result<(), String> {
    if launches.contains(&draft.id) {
        return Err("This agent was added with --acp for this launch. Restart without that flag to manage it here.".into());
    }
    if draft.id == "replay" {
        return Err("“replay” is reserved.".into());
    }
    if !valid_id(&draft.id) {
        return Err("Agent ID must start with a lowercase letter and use lowercase letters, digits, or single hyphens (up to 64 characters).".into());
    }
    if draft.name.is_empty()
        || draft.name.chars().count() > MAX_NAME_CHARS
        || draft.name.len() > MAX_NAME_BYTES
        || draft.name.chars().any(char::is_control)
    {
        return Err(if draft.name.chars().any(char::is_control) {
            "The display name contains an unsupported character.".into()
        } else {
            "Enter a display name of up to 128 characters.".into()
        });
    }
    validate_command(&draft.command)?;
    validate_args(&draft.args)?;
    validate_env(&draft.env)?;
    validate_mcp(&draft.mcp_servers)
}

pub fn probe(catalog: &Catalog, input: &AgentProbeInput) -> Result<AgentProbe, String> {
    let command = input.command.trim();
    validate_command(command)?;
    validate_args(&input.args)?;
    Ok(describe_check(catalog.diagnose(command), command))
}

pub fn inventory(
    catalog: &Catalog,
    file: &ProvidersFile,
    launches: &[LaunchAgent],
    warning: Option<String>,
) -> AgentInventory {
    let launch_ids = launches
        .iter()
        .map(|launch| launch.id.as_str())
        .collect::<BTreeSet<_>>();
    let mut yours = Vec::new();
    for provider in &file.providers {
        let preset = PRESETS.iter().find(|preset| preset.id == provider.id);
        let mut record =
            record_from_provider(catalog, provider, preset.map(|preset| preset.install_hint));
        if launch_ids.contains(provider.id.as_str()) {
            mark_launch(&mut record);
        }
        yours.push(record);
    }
    for launch in launches {
        if file
            .providers
            .iter()
            .any(|provider| provider.id == launch.id)
        {
            continue;
        }
        let mut record = record_from_launch(catalog, launch);
        mark_launch(&mut record);
        yours.push(record);
    }
    yours.sort_by(|left, right| {
        left.name
            .to_ascii_lowercase()
            .cmp(&right.name.to_ascii_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });

    let overridden = file
        .providers
        .iter()
        .map(|provider| provider.id.as_str())
        .collect::<BTreeSet<_>>();
    let mut builtins = Vec::new();
    for preset in PRESETS {
        if overridden.contains(preset.id) || launch_ids.contains(preset.id) {
            continue;
        }
        let enabled = !file.disabled.iter().any(|id| id == preset.id);
        let resolved = catalog.resolve_preset(preset);
        let installed = resolved.command.is_some();
        let (ready, status) = presence(enabled, installed);
        builtins.push(AgentRecord {
            id: preset.id.to_owned(),
            name: preset.name.to_owned(),
            origin: AgentOrigin::Preset,
            protocol: preset.protocol,
            enabled,
            ready,
            status,
            command: preset.program.to_owned(),
            args: preset.args.iter().map(|arg| (*arg).to_owned()).collect(),
            env: BTreeMap::new(),
            mcp_servers: Vec::new(),
            install_hint: preset.install_hint.to_owned(),
            resolved_path: resolved
                .command
                .and_then(|mut command| command.drain(..1).next()),
            editable: false,
            removable: false,
        });
    }
    yours.append(&mut builtins);
    AgentInventory {
        agents: yours,
        warning,
    }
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

fn record_from_provider(
    catalog: &Catalog,
    provider: &CustomProvider,
    install_hint: Option<&str>,
) -> AgentRecord {
    let path = catalog.which(&provider.command);
    let (ready, status) = presence(provider.enabled, path.is_some());
    AgentRecord {
        id: provider.id.clone(),
        name: provider.name.clone().unwrap_or_else(|| provider.id.clone()),
        origin: if install_hint.is_some() {
            AgentOrigin::Override
        } else {
            AgentOrigin::Custom
        },
        protocol: provider.protocol,
        enabled: provider.enabled,
        ready,
        status,
        command: provider.command.clone(),
        args: provider.args.clone(),
        env: provider.env.clone(),
        mcp_servers: provider.mcp_servers.clone(),
        install_hint: install_hint.unwrap_or("").to_owned(),
        resolved_path: path.map(|path| path.display().to_string()),
        editable: false,
        removable: false,
    }
}

fn record_from_launch(catalog: &Catalog, launch: &LaunchAgent) -> AgentRecord {
    let path = catalog.which(&launch.command);
    let (ready, status) = presence(true, path.is_some());
    AgentRecord {
        id: launch.id.clone(),
        name: launch.name.clone(),
        origin: AgentOrigin::Launch,
        protocol: Protocol::Acp,
        enabled: true,
        ready,
        status,
        command: launch.command.clone(),
        args: launch.args.clone(),
        env: BTreeMap::new(),
        mcp_servers: Vec::new(),
        install_hint: String::new(),
        resolved_path: path.map(|path| path.display().to_string()),
        editable: false,
        removable: false,
    }
}

fn mark_launch(record: &mut AgentRecord) {
    record.origin = AgentOrigin::Launch;
    record.editable = false;
    record.removable = false;
    record.enabled = true;
    record
        .status
        .push_str(" · --acp for this launch wins until restart");
}

fn presence(enabled: bool, installed: bool) -> (bool, String) {
    let status = if !installed {
        "Not installed".to_owned()
    } else if enabled {
        "Ready".to_owned()
    } else {
        "Installed".to_owned()
    };
    (enabled && installed, status)
}

fn describe_check(check: CommandCheck, command: &str) -> AgentProbe {
    match check {
        CommandCheck::Found(path) => AgentProbe {
            message: format!(
                "Found {}. Meridian starts it when a thread uses this agent.",
                path.display()
            ),
            resolved_path: Some(path.display().to_string()),
        },
        CommandCheck::Missing => AgentProbe {
            resolved_path: None,
            message: format!("Command not found: {command}. Install it, or give the full path."),
        },
        CommandCheck::NotAFile => AgentProbe {
            resolved_path: None,
            message: format!("{command} is a directory, not a program."),
        },
        CommandCheck::NotExecutable => AgentProbe {
            resolved_path: None,
            message: format!("{command} exists, but it is not executable."),
        },
    }
}

fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_ID_LEN
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && !id.ends_with('-')
        && !id.contains("--")
}

fn validate_command(command: &str) -> Result<(), String> {
    if command.is_empty() || command.len() > MAX_COMMAND_LEN {
        return Err("Enter the program to launch.".into());
    }
    if command.chars().any(char::is_control) {
        return Err("The program path contains an unsupported character.".into());
    }
    if command == "." || command == ".." || command.ends_with('/') || command.ends_with('\\') {
        return Err("Enter a program, not a directory.".into());
    }
    Ok(())
}

fn validate_args(args: &[String]) -> Result<(), String> {
    if args.len() > MAX_ARGS {
        return Err(format!("Use at most {MAX_ARGS} arguments."));
    }
    for arg in args {
        if arg.is_empty() || arg.len() > MAX_ARG_LEN || arg.chars().any(char::is_control) {
            return Err(if arg.chars().any(char::is_control) {
                "An argument contains an unsupported character.".into()
            } else if arg.is_empty() {
                "Remove blank arguments.".into()
            } else {
                format!("Each argument must be at most {MAX_ARG_LEN} characters.")
            });
        }
    }
    Ok(())
}

fn validate_env(env: &BTreeMap<String, String>) -> Result<(), String> {
    if env.len() > MAX_ENV {
        return Err(format!("Set at most {MAX_ENV} environment variables."));
    }
    for (key, value) in env {
        if !valid_env_key(key) {
            return Err(
                if key.chars().any(char::is_control) || key.len() > MAX_ENV_KEY {
                    "An environment name is invalid.".into()
                } else {
                    format!(
                        "“{key}” is not an environment name. Use letters, digits, and underscores, and don’t start with a digit."
                    )
                },
            );
        }
        if value.is_empty() {
            return Err(if key == "PATH" {
                "PATH cannot be empty.".into()
            } else {
                format!("{key} cannot be empty. Remove the variable instead.")
            });
        }
        if value.chars().any(char::is_control) {
            return Err(format!("{key} contains an unsupported character."));
        }
        if value.len() > MAX_ENV_VALUE {
            return Err(format!("The value of {key} is too long."));
        }
    }
    Ok(())
}

fn valid_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_alphabetic() || first == b'_' => {}
        _ => return false,
    }
    key.len() <= MAX_ENV_KEY && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn validate_mcp(servers: &[Value]) -> Result<(), String> {
    if servers.len() > MAX_MCP_SERVERS {
        return Err(format!("Configure at most {MAX_MCP_SERVERS} MCP servers."));
    }
    if servers.iter().any(|server| !server.is_object()) {
        return Err("Each MCP server must be a JSON object.".into());
    }
    let bytes = serde_json::to_vec(servers).map_err(|_| "Could not read the MCP server list.")?;
    if bytes.len() > MAX_MCP_BYTES {
        return Err("The MCP server list is too large.".into());
    }
    Ok(())
}

fn env_duplicate(key: &str) -> String {
    if valid_env_key(key) {
        format!("{key} is listed twice.")
    } else {
        "An environment variable is listed twice.".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::AgentSource;

    fn executable(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn catalog(dir: &std::path::Path) -> Catalog {
        Catalog::new(Some(dir.as_os_str().to_owned()), Some(dir))
    }

    fn sample(command: &str) -> AgentDraft {
        AgentDraft {
            id: "mine".into(),
            name: "Mine".into(),
            command: command.into(),
            ..AgentDraft::default()
        }
    }

    #[test]
    fn slug_and_command_line_cover_quotes_and_rejects() {
        assert_eq!(slug_id("  My Agent!! "), "my-agent");
        assert_eq!(slug_id("---"), "");
        assert_eq!(
            split_command_line(r#"agent acp --name "My agent" --flag"#).unwrap(),
            ["agent", "acp", "--name", "My agent", "--flag"]
        );
        assert_eq!(split_command_line("'a b'").unwrap(), ["a b"]);
        assert!(split_command_line("agent \"unterminated").is_err());
        assert!(split_command_line("trailing \\").is_err());
        assert!(split_command_line("   ").is_err());
    }

    #[test]
    fn drafts_reject_reserved_ids_secrets_in_errors_and_bad_shapes() {
        let mut draft = sample("agent");
        draft.id = "replay".into();
        let error = prepare_draft(&mut draft, &BTreeSet::new()).unwrap_err();
        assert!(error.contains("reserved"));

        let mut draft = sample("agent");
        draft.env.insert("TOKEN".into(), "super-secret".into());
        draft.env.insert("BAD KEY".into(), "nope".into());
        let error = prepare_draft(&mut draft, &BTreeSet::new()).unwrap_err();
        assert!(error.contains("BAD KEY"));
        assert!(!error.contains("super-secret"));
        assert!(!format!("{draft:?}").contains("super-secret"));

        let mut draft = sample("agent");
        draft.mcp_servers = vec![Value::String("nope".into())];
        assert!(prepare_draft(&mut draft, &BTreeSet::new()).is_err());

        let mut draft = sample("~/bin/");
        assert!(prepare_draft(&mut draft, &BTreeSet::new()).is_err());

        let mut launches = BTreeSet::new();
        launches.insert("mine".into());
        let mut draft = sample("agent");
        assert!(
            prepare_draft(&mut draft, &launches)
                .unwrap_err()
                .contains("--acp")
        );
    }

    #[test]
    fn inventory_overrides_presets_and_preserves_disabled_builtins() {
        let dir = tempfile::tempdir().unwrap();
        let program = executable(dir.path(), "my-agent");
        let mut file = ProvidersFile::default();
        file.disabled.push("goose".into());
        file.disabled.push("kept-unknown".into());
        let mut saved = sample(&program.display().to_string());
        saved.id = "claude".into();
        saved.name = "Claude staging".into();
        insert_agent(&mut file, &saved).unwrap();
        let inventory = inventory(&catalog(dir.path()), &file, &[], None);
        assert_eq!(
            inventory
                .agents
                .iter()
                .filter(|agent| agent.id == "claude")
                .count(),
            1
        );
        let claude = inventory
            .agents
            .iter()
            .find(|agent| agent.id == "claude")
            .unwrap();
        assert_eq!(claude.origin, AgentOrigin::Override);
        assert!(claude.ready);
        let goose = inventory
            .agents
            .iter()
            .find(|agent| agent.id == "goose")
            .unwrap();
        assert!(!goose.enabled);
        assert_eq!(goose.status, "Not installed");
        set_enabled(&mut file, "goose", true).unwrap();
        assert!(!file.disabled.iter().any(|id| id == "goose"));
        assert!(file.disabled.iter().any(|id| id == "kept-unknown"));
        remove_agent(&mut file, "claude").unwrap();
        assert!(remove_agent(&mut file, "goose").is_err());
        let resolved = catalog(dir.path()).resolve_all(&file);
        assert_eq!(
            resolved
                .iter()
                .find(|agent| agent.id == "claude")
                .unwrap()
                .source,
            AgentSource::Preset
        );
    }

    #[test]
    fn duplicate_ids_in_a_file_are_rejected() {
        let mut file = ProvidersFile::default();
        insert_agent(&mut file, &sample("agent")).unwrap();
        file.providers.push(file.providers[0].clone());
        assert!(check_file(&file).unwrap_err().contains("more than once"));
    }
}
