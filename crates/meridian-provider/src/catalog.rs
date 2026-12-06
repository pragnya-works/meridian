//! Known agent presets, user provider configuration, and executable lookup.
//!
//! Desktop launches inherit a minimal PATH, so lookup also searches the
//! directories agent installers commonly use, and spawned agents receive the
//! same search path.

use crate::ProviderDriver;
use crate::acp::{AcpProvider, AcpProviderConfig};
use crate::codex::{CodexConfig, CodexProvider};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Wire protocol an agent speaks over stdio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    #[default]
    Acp,
    /// `codex app-server` JSON-RPC.
    CodexAppServer,
}

/// How an agent is reached when its preferred ACP binary is missing.
#[derive(Clone, Copy, Debug)]
pub struct NpxFallback {
    /// npm package that implements the ACP adapter.
    pub package: &'static str,
    /// CLI the adapter drives; it must be installed and signed in.
    pub requires: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct AgentPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub program: &'static str,
    pub args: &'static [&'static str],
    pub npx: Option<NpxFallback>,
    pub protocol: Protocol,
    pub install_hint: &'static str,
}

pub const PRESETS: &[AgentPreset] = &[
    AgentPreset {
        id: "claude",
        name: "Claude Code",
        program: "claude-agent-acp",
        args: &[],
        npx: Some(NpxFallback {
            package: "@agentclientprotocol/claude-agent-acp",
            requires: "claude",
        }),
        protocol: Protocol::Acp,
        install_hint: "npm i -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp",
    },
    AgentPreset {
        id: "codex",
        name: "Codex",
        program: "codex",
        args: &["app-server"],
        npx: None,
        protocol: Protocol::CodexAppServer,
        install_hint: "npm i -g @openai/codex",
    },
    AgentPreset {
        id: "opencode",
        name: "OpenCode",
        program: "opencode",
        args: &["acp"],
        npx: None,
        protocol: Protocol::Acp,
        install_hint: "curl -fsSL https://opencode.ai/install | bash",
    },
    AgentPreset {
        id: "kiro",
        name: "Kiro",
        program: "kiro-cli",
        args: &["acp"],
        npx: None,
        protocol: Protocol::Acp,
        install_hint: "Install Kiro CLI from https://kiro.dev",
    },
    AgentPreset {
        id: "devin",
        name: "Devin",
        program: "devin",
        args: &["acp"],
        npx: None,
        protocol: Protocol::Acp,
        install_hint: "Install Devin CLI from https://devin.ai",
    },
    AgentPreset {
        id: "factory-droid",
        name: "Factory Droid",
        program: "droid",
        args: &["exec", "--output-format", "acp"],
        npx: None,
        protocol: Protocol::Acp,
        install_hint: "Install Droid CLI from https://docs.factory.com/ide-integrations",
    },
    AgentPreset {
        id: "gemini",
        name: "Gemini CLI",
        program: "gemini",
        args: &["--experimental-acp"],
        npx: None,
        protocol: Protocol::Acp,
        install_hint: "npm i -g @google/gemini-cli",
    },
    AgentPreset {
        id: "qwen",
        name: "Qwen Code",
        program: "qwen",
        args: &["--experimental-acp"],
        npx: None,
        protocol: Protocol::Acp,
        install_hint: "npm i -g @qwen-code/qwen-code",
    },
    AgentPreset {
        id: "kilo",
        name: "Kilo Code",
        program: "kilo",
        args: &["acp"],
        npx: None,
        protocol: Protocol::Acp,
        install_hint: "npm i -g @kilocode/cli",
    },
    AgentPreset {
        id: "goose",
        name: "Goose",
        program: "goose",
        args: &["acp"],
        npx: None,
        protocol: Protocol::Acp,
        install_hint: "Install Goose from https://block.github.io/goose",
    },
    AgentPreset {
        id: "auggie",
        name: "Auggie",
        program: "auggie",
        args: &["--acp"],
        npx: None,
        protocol: Protocol::Acp,
        install_hint: "npm i -g @augmentcode/auggie",
    },
];

/// User provider configuration, stored as JSON next to the database.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvidersFile {
    #[serde(default)]
    pub providers: Vec<CustomProvider>,
    /// Preset ids that should not be registered even when installed.
    #[serde(default)]
    pub disabled: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomProvider {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub mcp_servers: Vec<serde_json::Value>,
    #[serde(default)]
    pub protocol: Protocol,
    /// When false the agent stays in the file and is not launched.
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

impl std::fmt::Debug for CustomProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CustomProvider")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .field("mcp_servers", &self.mcp_servers.len())
            .field("protocol", &self.protocol)
            .field("enabled", &self.enabled)
            .finish()
    }
}

impl ProvidersFile {
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|error| format!("invalid provider config {}: {error}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("cannot read {}: {error}", path.display())),
        }
    }
}

/// A preset or custom agent resolved against this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAgent {
    pub id: String,
    pub name: String,
    /// Launch command when available, otherwise `None` with a reason.
    pub command: Option<Vec<String>>,
    pub source: AgentSource,
    pub protocol: Protocol,
    pub status: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentSource {
    Preset,
    Config,
}

pub struct Catalog {
    search_path: OsString,
    dirs: Vec<PathBuf>,
    home: Option<PathBuf>,
}

impl Catalog {
    pub fn from_env() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        Self::new(std::env::var_os("PATH"), home.as_deref())
    }

    pub fn new(path: Option<OsString>, home: Option<&Path>) -> Self {
        let mut dirs = path
            .as_ref()
            .map(|path| std::env::split_paths(path).collect::<Vec<_>>())
            .unwrap_or_default();
        let mut extras = vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
        ];
        if let Some(home) = home {
            for relative in [
                ".local/bin",
                ".cargo/bin",
                ".opencode/bin",
                ".bun/bin",
                ".npm-global/bin",
                ".volta/bin",
                ".deno/bin",
            ] {
                extras.push(home.join(relative));
            }
        }
        for extra in extras {
            if !dirs.contains(&extra) {
                dirs.push(extra);
            }
        }
        let search_path = std::env::join_paths(&dirs).unwrap_or_default();
        Self {
            search_path,
            dirs,
            home: home.map(Path::to_path_buf),
        }
    }

    pub fn search_path(&self) -> &OsString {
        &self.search_path
    }

    pub fn which(&self, program: &str) -> Option<PathBuf> {
        match self.diagnose(program) {
            CommandCheck::Found(path) => Some(path),
            CommandCheck::Missing | CommandCheck::NotAFile | CommandCheck::NotExecutable => None,
        }
    }

    /// Distinguishes a missing program from one that exists but cannot be launched.
    pub fn diagnose(&self, program: &str) -> CommandCheck {
        let expanded = self.expand_user_path(program);
        if command_is_explicit(program) {
            return diagnose_path(&expanded);
        }
        self.dirs
            .iter()
            .map(|dir| dir.join(program))
            .find_map(|path| matches!(diagnose_path(&path), CommandCheck::Found(_)).then_some(path))
            .map(CommandCheck::Found)
            .unwrap_or(CommandCheck::Missing)
    }

    fn expand_user_path(&self, program: &str) -> PathBuf {
        let Some(home) = &self.home else {
            return PathBuf::from(program);
        };
        if program == "~" {
            return home.clone();
        }
        program
            .strip_prefix("~/")
            .map(|rest| home.join(rest))
            .unwrap_or_else(|| PathBuf::from(program))
    }

    pub fn resolve_preset(&self, preset: &AgentPreset) -> ResolvedAgent {
        let resolved = |command: Vec<String>, status: String| ResolvedAgent {
            id: preset.id.to_owned(),
            name: preset.name.to_owned(),
            command: Some(command),
            source: AgentSource::Preset,
            protocol: preset.protocol,
            status,
        };
        if let Some(path) = self.which(preset.program).or_else(|| {
            (preset.program == "claude-agent-acp")
                .then(|| self.which("claude-code-acp"))
                .flatten()
        }) {
            let mut command = vec![path.display().to_string()];
            command.extend(preset.args.iter().map(|arg| (*arg).to_owned()));
            return resolved(command, format!("found {}", path.display()));
        }
        if let Some(npx) = preset.npx
            && let Some(cli) = self.which(npx.requires)
            && let Some(npx_path) = self.which("npx")
        {
            return resolved(
                vec![
                    npx_path.display().to_string(),
                    "-y".to_owned(),
                    npx.package.to_owned(),
                ],
                format!("via npx {} (uses {})", npx.package, cli.display()),
            );
        }
        ResolvedAgent {
            id: preset.id.to_owned(),
            name: preset.name.to_owned(),
            command: None,
            source: AgentSource::Preset,
            protocol: preset.protocol,
            status: format!("not installed; {}", preset.install_hint),
        }
    }

    /// Resolves every preset and custom provider. Custom entries replace a
    /// preset with the same id.
    pub fn resolve_all(&self, file: &ProvidersFile) -> Vec<ResolvedAgent> {
        let mut agents = PRESETS
            .iter()
            .filter(|preset| !file.disabled.iter().any(|id| id == preset.id))
            .filter(|preset| !file.providers.iter().any(|custom| custom.id == preset.id))
            .map(|preset| self.resolve_preset(preset))
            .collect::<Vec<_>>();
        for custom in &file.providers {
            let name = custom.name.clone().unwrap_or_else(|| custom.id.clone());
            if !custom.enabled {
                agents.push(ResolvedAgent {
                    id: custom.id.clone(),
                    name,
                    command: None,
                    source: AgentSource::Config,
                    protocol: custom.protocol,
                    status: "turned off".to_owned(),
                });
                continue;
            }
            let command = self.which(&custom.command).map(|path| {
                let mut command = vec![path.display().to_string()];
                command.extend(custom.args.iter().cloned());
                command
            });
            agents.push(ResolvedAgent {
                id: custom.id.clone(),
                name,
                status: match &command {
                    Some(command) => format!("configured {}", command[0]),
                    None => format!("command not found: {}", custom.command),
                },
                command,
                source: AgentSource::Config,
                protocol: custom.protocol,
            });
        }
        agents
    }

    /// Builds the driver for an available agent, speaking its protocol.
    pub fn driver(
        &self,
        agent: &ResolvedAgent,
        file: &ProvidersFile,
    ) -> Option<Arc<dyn ProviderDriver>> {
        let config = self.acp_config(agent, file)?;
        Some(match agent.protocol {
            Protocol::Acp => Arc::new(AcpProvider::new(config)),
            Protocol::CodexAppServer => Arc::new(CodexProvider::new(CodexConfig {
                instance_id: config.instance_id,
                display_name: config.display_name,
                program: config.program,
                args: config.args,
                env: config.env,
            })),
        })
    }

    /// Builds the launch config for an available agent.
    pub fn acp_config(
        &self,
        agent: &ResolvedAgent,
        file: &ProvidersFile,
    ) -> Option<AcpProviderConfig> {
        let command = agent.command.as_ref()?;
        let custom = file.providers.iter().find(|custom| custom.id == agent.id);
        let mut env = vec![(
            "PATH".to_owned(),
            self.search_path.to_string_lossy().into_owned(),
        )];
        if let Some(custom) = custom {
            env.extend(
                custom
                    .env
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone())),
            );
        }
        Some(AcpProviderConfig {
            instance_id: agent.id.clone(),
            display_name: agent.name.clone(),
            program: command[0].clone(),
            args: command[1..].to_vec(),
            env,
            mcp_servers: serde_json::Value::Array(
                custom
                    .map(|custom| custom.mcp_servers.clone())
                    .unwrap_or_default(),
            ),
        })
    }
}

/// Why a program string can or cannot be launched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandCheck {
    Found(PathBuf),
    Missing,
    NotAFile,
    NotExecutable,
}

fn command_is_explicit(program: &str) -> bool {
    program.starts_with('~')
        || program.contains('/')
        || program.contains('\\')
        || Path::new(program).is_absolute()
}

fn diagnose_path(path: &Path) -> CommandCheck {
    match path.metadata() {
        Ok(metadata) if metadata.is_file() => {
            if is_executable(path) {
                CommandCheck::Found(path.to_path_buf())
            } else {
                CommandCheck::NotExecutable
            }
        }
        Ok(_) => CommandCheck::NotAFile,
        Err(_) => CommandCheck::Missing,
    }
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn isolated(dir: &Path) -> Catalog {
        Catalog {
            search_path: dir.as_os_str().to_owned(),
            dirs: vec![dir.to_path_buf()],
            home: None,
        }
    }

    #[test]
    fn home_install_dirs_are_searched_even_with_a_minimal_path() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".opencode/bin")).unwrap();
        let opencode = executable(&home.path().join(".opencode/bin"), "opencode");
        let catalog = Catalog::new(Some("/usr/bin".into()), Some(home.path()));
        assert_eq!(catalog.which("opencode"), Some(opencode));
    }

    #[test]
    fn preset_prefers_native_binary_then_npx_fallback() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "claude");
        executable(dir.path(), "npx");
        let catalog = isolated(dir.path());
        let claude = PRESETS.iter().find(|preset| preset.id == "claude").unwrap();
        let resolved = catalog.resolve_preset(claude);
        let command = resolved.command.unwrap();
        assert!(command[0].ends_with("npx"));
        assert_eq!(
            command[1..],
            ["-y", "@agentclientprotocol/claude-agent-acp"]
        );

        executable(dir.path(), "claude-code-acp");
        let resolved = catalog.resolve_preset(claude);
        assert!(resolved.command.unwrap()[0].ends_with("claude-code-acp"));
    }

    #[test]
    fn codex_uses_the_native_app_server() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "codex");
        let catalog = isolated(dir.path());
        let agents = catalog.resolve_all(&ProvidersFile::default());
        let codex = agents.iter().find(|agent| agent.id == "codex").unwrap();
        assert_eq!(codex.protocol, Protocol::CodexAppServer);
        assert_eq!(codex.command.as_ref().unwrap()[1..], ["app-server"]);
        let driver = catalog.driver(codex, &ProvidersFile::default()).unwrap();
        assert_eq!(driver.descriptor().driver, "codex");
    }

    #[test]
    fn factory_droid_uses_the_installed_cli_in_acp_mode() {
        let dir = tempfile::tempdir().unwrap();
        let droid = executable(dir.path(), "droid");
        let catalog = isolated(dir.path());
        let file = ProvidersFile::default();
        let agents = catalog.resolve_all(&file);
        let factory = agents
            .iter()
            .find(|agent| agent.id == "factory-droid")
            .unwrap();
        assert_eq!(factory.protocol, Protocol::Acp);
        let config = catalog.acp_config(factory, &file).unwrap();
        assert_eq!(config.program, droid.to_string_lossy());
        assert_eq!(config.args, ["exec", "--output-format", "acp"]);
    }

    #[test]
    fn npx_fallback_requires_the_underlying_cli() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "npx");
        let catalog = isolated(dir.path());
        let claude = PRESETS.iter().find(|preset| preset.id == "claude").unwrap();
        let resolved = catalog.resolve_preset(claude);
        assert!(resolved.command.is_none());
        assert!(resolved.status.contains("not installed"));
    }

    #[test]
    fn config_overrides_presets_and_disables_by_id() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "devin");
        executable(dir.path(), "kiro-cli");
        let my_agent = executable(dir.path(), "my-agent");
        let file: ProvidersFile = serde_json::from_str(&format!(
            r#"{{
                "disabled": ["kiro"],
                "providers": [{{
                    "id": "devin", "name": "Devin (staging)",
                    "command": "{}", "args": ["acp", "--staging"],
                    "env": {{"DEVIN_ENV": "staging"}}
                }}]
            }}"#,
            my_agent.display()
        ))
        .unwrap();
        let catalog = isolated(dir.path());
        let agents = catalog.resolve_all(&file);
        assert!(!agents.iter().any(|agent| agent.id == "kiro"));
        let devin = agents
            .iter()
            .filter(|agent| agent.id == "devin")
            .collect::<Vec<_>>();
        assert_eq!(devin.len(), 1);
        assert_eq!(devin[0].source, AgentSource::Config);
        let config = catalog.acp_config(devin[0], &file).unwrap();
        assert_eq!(config.args, ["acp", "--staging"]);
        assert!(
            config
                .env
                .iter()
                .any(|(key, value)| key == "DEVIN_ENV" && value == "staging")
        );
        assert!(config.env.iter().any(|(key, _)| key == "PATH"));
        assert_eq!(config.display_name, "Devin (staging)");
    }

    #[test]
    fn missing_config_file_is_empty_and_invalid_json_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            ProvidersFile::load(&dir.path().join("missing.json")).unwrap(),
            ProvidersFile::default()
        );
        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, "{").unwrap();
        assert!(
            ProvidersFile::load(&bad)
                .unwrap_err()
                .contains("invalid provider config")
        );
    }

    #[test]
    fn disabled_custom_agents_are_not_launchable() {
        let dir = tempfile::tempdir().unwrap();
        let program = executable(dir.path(), "my-agent");
        let file: ProvidersFile = serde_json::from_str(&format!(
            r#"{{"providers":[{{"id":"mine","command":"{}","enabled":false}}]}}"#,
            program.display()
        ))
        .unwrap();
        let agent = isolated(dir.path())
            .resolve_all(&file)
            .into_iter()
            .find(|agent| agent.id == "mine")
            .unwrap();
        assert!(agent.command.is_none());
        assert_eq!(agent.status, "turned off");
        assert!(isolated(dir.path()).driver(&agent, &file).is_none());
    }

    #[test]
    fn tilde_paths_resolve_inside_the_home_directory() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("bin")).unwrap();
        let program = executable(&home.path().join("bin"), "my-agent");
        let catalog = Catalog::new(Some("/usr/bin".into()), Some(home.path()));
        assert_eq!(catalog.which("~/bin/my-agent"), Some(program));
        assert_eq!(
            catalog.diagnose("~/bin"),
            crate::catalog::CommandCheck::NotAFile
        );
    }

    #[test]
    fn provider_debug_lists_environment_names_without_values() {
        let provider = CustomProvider {
            id: "mine".into(),
            name: None,
            command: "agent".into(),
            args: vec![],
            env: BTreeMap::from([("TOKEN".into(), "secret-value".into())]),
            mcp_servers: vec![],
            protocol: Protocol::Acp,
            enabled: true,
        };
        let rendered = format!("{provider:?}");
        assert!(rendered.contains("TOKEN"));
        assert!(!rendered.contains("secret-value"));
    }
}
