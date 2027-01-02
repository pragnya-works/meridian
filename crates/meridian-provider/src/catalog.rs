#[cfg(test)]
mod tests;

use crate::acp::{AcpProvider, AcpProviderConfig};
use crate::codex::{CodexConfig, CodexProvider};
use crate::driver::ProviderDriver;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    #[default]
    Acp,
    CodexAppServer,
}

#[derive(Clone, Copy, Debug)]
pub struct NpxFallback {
    pub package: &'static str,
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
        id: "grok",
        name: "Grok Build",
        program: "grok",
        args: &["agent", "--no-leader", "stdio"],
        npx: None,
        protocol: Protocol::Acp,
        install_hint: "curl -fsSL https://x.ai/cli/install.sh | bash",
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvidersFile {
    #[serde(default)]
    pub providers: Vec<CustomProvider>,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAgent {
    pub id: String,
    pub name: String,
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
                ".grok/bin",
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
