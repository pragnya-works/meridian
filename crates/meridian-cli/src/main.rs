use clap::{Parser, Subcommand};
use meridian_mcp::McpServer;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::Runtime;
use meridian_server::transport::{TransportConfig, serve};
use meridian_store::Store;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(
    name = "meridian",
    version,
    about = "Rust-native control plane for coding agents"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start the orchestration server.
    Serve {
        #[arg(long, default_value = "127.0.0.1:7373")]
        bind: SocketAddr,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        auth_token: Option<String>,
        /// Register an ACP provider as instance=program,arg1,arg2.
        #[arg(long = "acp")]
        acp_providers: Vec<String>,
    },
    /// Run a stdio MCP server for orchestration tools.
    Mcp {
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Register an ACP provider as instance=program,arg1,arg2.
        #[arg(long = "acp")]
        acp_providers: Vec<String>,
    },
    /// Open the desktop interface.
    Ui,
    /// Check provider and environment health.
    Doctor,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let cli = Cli::parse();
    let result = match cli.command.unwrap_or(Command::Ui) {
        Command::Serve {
            bind,
            data_dir,
            auth_token,
            acp_providers,
        } => serve_command(bind, data_dir, auth_token, acp_providers).await,
        Command::Mcp {
            data_dir,
            acp_providers,
        } => mcp_command(data_dir, acp_providers).await,
        Command::Ui => meridian_ui::run().map_err(|error| error.to_string().into()),
        Command::Doctor => {
            doctor_command();
            Ok(())
        }
    };
    if let Err(error) = result {
        eprintln!("meridian: {error}");
        std::process::exit(1);
    }
}

async fn serve_command(
    bind: SocketAddr,
    data_dir: Option<PathBuf>,
    auth_token: Option<String>,
    acp_providers: Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (runtime, database) = build_runtime(data_dir, acp_providers).await?;
    let auth_token = auth_token.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let transport = serve(
        runtime,
        TransportConfig {
            bind_addr: bind,
            auth_token: Some(auth_token.clone()),
        },
    )
    .await?;
    let address = transport.local_addr();
    println!("meridian server listening on http://{address}");
    println!("master auth token: {auth_token}");
    println!("database: {}", database.display());

    tokio::signal::ctrl_c().await?;
    transport.shutdown().await?;
    Ok(())
}

async fn build_runtime(
    data_dir: Option<PathBuf>,
    acp_providers: Vec<String>,
) -> Result<(Runtime, PathBuf), Box<dyn std::error::Error>> {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    let database = data_dir.join("state.sqlite");
    let store = Store::open(&database).await?;
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ReplayProvider::default()));
    for spec in acp_providers {
        let config = parse_acp_provider(&spec)?;
        tracing::info!(instance = %config.instance_id, program = %config.program, "registered ACP provider");
        providers.register(Arc::new(AcpProvider::new(config)));
    }
    if command_exists("devin") {
        providers.register(Arc::new(AcpProvider::new(AcpProviderConfig {
            instance_id: "devin".to_owned(),
            program: "devin".to_owned(),
            args: vec!["acp".to_owned()],
            env: vec![],
            mcp_servers: serde_json::json!([]),
        })));
        tracing::info!("registered detected Devin ACP provider");
    }
    Ok((Runtime::new(store, providers).await?, database))
}

async fn mcp_command(
    data_dir: Option<PathBuf>,
    acp_providers: Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (runtime, _) = build_runtime(data_dir, acp_providers).await?;
    let server = McpServer::new(runtime);
    server
        .serve(tokio::io::stdin(), tokio::io::stdout())
        .await?;
    Ok(())
}

fn doctor_command() {
    println!("meridian doctor");
    println!("  replay provider: available");
    for command in [
        "devin",
        "claude",
        "codex",
        "opencode",
        "kiro",
        "kilocode",
        "cursor-agent",
    ] {
        let status = if command_exists(command) {
            "found"
        } else {
            "missing"
        };
        let driver = match command {
            "devin" => "ACP driver",
            _ => "adapter not wired yet",
        };
        println!("  {command}: {status} ({driver})");
    }
}

fn command_exists(command: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|directory| {
        let candidate = directory.join(command);
        candidate.is_file() && is_executable(&candidate)
    })
}

#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_path: &std::path::Path) -> bool {
    true
}

fn default_data_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("MERIDIAN_HOME") {
        return PathBuf::from(path);
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".meridian");
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(home).join(".meridian");
    }
    PathBuf::from(".meridian")
}

fn parse_acp_provider(spec: &str) -> Result<AcpProviderConfig, Box<dyn std::error::Error>> {
    let (instance_id, command) = spec
        .split_once('=')
        .ok_or_else(|| format!("invalid ACP provider `{spec}`; expected instance=program,arg1"))?;
    let mut parts = command
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty());
    let program = parts
        .next()
        .ok_or_else(|| format!("invalid ACP provider `{spec}`; missing program"))?;
    if instance_id.trim().is_empty() {
        return Err(format!("invalid ACP provider `{spec}`; missing instance id").into());
    }
    Ok(AcpProviderConfig {
        instance_id: instance_id.trim().to_owned(),
        program: program.to_owned(),
        args: parts.map(str::to_owned).collect(),
        env: vec![],
        mcp_servers: serde_json::json!([]),
    })
}

#[cfg(test)]
mod tests {
    use super::parse_acp_provider;

    #[test]
    fn acp_provider_spec_parses_program_and_args() {
        let parsed = parse_acp_provider("devin=devin,acp,--verbose").unwrap();
        assert_eq!(parsed.instance_id, "devin");
        assert_eq!(parsed.program, "devin");
        assert_eq!(parsed.args, vec!["acp", "--verbose"]);
    }

    #[test]
    fn acp_provider_spec_rejects_missing_program() {
        assert!(parse_acp_provider("devin=").is_err());
    }
}
