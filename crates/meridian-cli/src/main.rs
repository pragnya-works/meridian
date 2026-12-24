#[cfg(unix)]
mod mcp;
#[cfg(not(unix))]
#[path = "mcp_unshared.rs"]
mod mcp;
mod mcp_direct;

use clap::{Parser, Subcommand};
use meridian_core::domain::RuntimeMode;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::agents::LaunchAgent;
use meridian_provider::catalog::{Catalog, ProvidersFile};
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{RelayCommand, Runtime};
use meridian_store::Store;
use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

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
        /// Register an ACP provider as instance=program,arg1,arg2. This has no
        /// effect while the desktop or `meridian serve` is running.
        #[arg(long = "acp")]
        acp_providers: Vec<String>,
        /// The most access the client's threads may have: approval-required,
        /// auto-accept-edits, auto or full-access.
        #[arg(long, default_value = "approval-required", value_parser = parse_access)]
        max_access: RuntimeMode,
    },
    /// Connect an agent to the running Meridian's sub-agent tools. The agents
    /// Meridian runs start it themselves.
    #[command(hide = true)]
    McpDelegate,
    /// Own the database for `meridian mcp` clients. They start it themselves.
    #[command(hide = true)]
    McpHost {
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long = "acp")]
        acp_providers: Vec<String>,
    },
    /// Open the desktop interface. Starts a private in-process server unless
    /// --connect points at a running one.
    Ui {
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Register an ACP provider as instance=program,arg1,arg2.
        #[arg(long = "acp")]
        acp_providers: Vec<String>,
        /// URL of a running `meridian serve`; its master token is read from
        /// MERIDIAN_AUTH_TOKEN.
        #[arg(long)]
        connect: Option<String>,
    },
    /// Check provider and environment health.
    Doctor {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

type CliResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The runtime behind the desktop.
enum Desktop<A> {
    /// Its own, and where the database is.
    Owned(Box<Runtime>, PathBuf),
    /// That of another process, for as long as `attachment` is held.
    #[cfg_attr(not(unix), expect(dead_code, reason = "needs Unix sockets"))]
    Attached {
        url: String,
        auth_token: String,
        attachment: A,
    },
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    install_crash_hook(cli.command_data_dir());
    let command = cli.command.unwrap_or(Command::Ui {
        data_dir: None,
        acp_providers: vec![],
        connect: None,
    });
    let result = match command {
        Command::Serve {
            bind,
            data_dir,
            auth_token,
            acp_providers,
        } => block_on(serve_command(bind, data_dir, auth_token, acp_providers)),
        Command::Mcp {
            data_dir,
            acp_providers,
            max_access,
        } => block_on(mcp::run(data_dir, acp_providers, max_access)),
        Command::McpDelegate => block_on(async {
            meridian_server::relay(tokio::io::stdin(), tokio::io::stdout()).await?;
            // A read of standard input can still be waiting, which would
            // keep the process alive behind an agent that has gone.
            std::process::exit(0)
        }),
        Command::McpHost {
            data_dir,
            acp_providers,
        } => block_on(mcp::host(data_dir, acp_providers)),
        Command::Ui {
            data_dir,
            acp_providers,
            connect,
        } => {
            let result = ui_command(data_dir, acp_providers, connect);
            // Started from the Dock or a menu, nobody sees standard error.
            if let Err(error) = &result
                && !std::io::stderr().is_terminal()
            {
                meridian_ui::show_startup_error(&error.to_string());
            }
            result
        }
        Command::Doctor { data_dir } => doctor_command(data_dir),
    };
    if let Err(error) = result {
        eprintln!("meridian: {error}");
        std::process::exit(1);
    }
}

impl Cli {
    fn command_data_dir(&self) -> PathBuf {
        match self.command.as_ref() {
            Some(Command::Serve { data_dir, .. })
            | Some(Command::Mcp { data_dir, .. })
            | Some(Command::McpHost { data_dir, .. })
            | Some(Command::Ui { data_dir, .. })
            | Some(Command::Doctor { data_dir }) => {
                data_dir.clone().unwrap_or_else(default_data_dir)
            }
            Some(Command::McpDelegate) | None => default_data_dir(),
        }
    }
}

/// Records panics locally, never transmits them, and leaves the sharing choice
/// with the user. The desktop surfaces the newest unreported file once on the
/// next launch.
fn install_crash_hook(data_dir: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write_crash_report(&data_dir, info);
        previous(info);
    }));
}

fn write_crash_report(data_dir: &std::path::Path, info: &std::panic::PanicHookInfo<'_>) {
    let folder = data_dir.join("crashes");
    if std::fs::create_dir_all(&folder).is_err() {
        return;
    }
    let thread = std::thread::current();
    let payload = info
        .payload()
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string panic payload");
    let location = info
        .location()
        .map(|location| {
            format!(
                "{}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            )
        })
        .unwrap_or_else(|| "unknown location".to_owned());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|time| time.as_secs())
        .unwrap_or(0);
    let path = folder.join(format!("crash-{stamp}-{}.txt", std::process::id()));
    let report = format!(
        "Meridian crash report\n\nthread: {}\nlocation: {location}\npanic: {payload}\n\nThis file is local-only diagnostic data. Review it before sharing.\nbacktrace:\n{}\n",
        thread.name().unwrap_or("unnamed"),
        std::backtrace::Backtrace::force_capture()
    );
    let _ = std::fs::write(path, report);
}

fn block_on(future: impl std::future::Future<Output = CliResult>) -> CliResult {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(future)
}

/// The window must own the main thread (macOS requires it), so the server
/// runs on a small runtime alongside it and the UI talks to it over loopback
/// with a token that lives only for this launch.
fn ui_command(
    data_dir: Option<PathBuf>,
    acp_providers: Vec<String>,
    connect: Option<String>,
) -> CliResult {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    let appearance = data_dir.join("appearance.json");
    if let Some(url) = connect {
        let auth_token = std::env::var("MERIDIAN_AUTH_TOKEN")
            .map_err(|_| "--connect needs MERIDIAN_AUTH_TOKEN set to the server's master token")?;
        return open_window(url, auth_token, appearance);
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("meridian-server")
        .enable_all()
        .build()?;
    let (transport, sharing, auth_token) =
        match runtime.block_on(mcp::claim_desktop(&data_dir, acp_providers))? {
            Desktop::Attached {
                url,
                auth_token,
                // Held until the window is closed.
                attachment: _attachment,
            } => {
                tracing::info!("using the runtime of an MCP host whose agents are at work");
                return open_window(url, auth_token, appearance);
            }
            Desktop::Owned(orchestration, database) => runtime.block_on(async {
                tracing::info!(database = %database.display(), "embedded server ready");
                let sharing = mcp::share(&data_dir, Runtime::clone(&orchestration)).await;
                let auth_token = uuid::Uuid::new_v4().simple().to_string();
                let config = TransportConfig {
                    bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
                    auth_token: Some(auth_token.clone()),
                };
                let transport = serve(*orchestration, config).await?;
                CliResult::Ok((transport, sharing, auth_token))
            })?,
        };
    let url = format!("http://{}", transport.local_addr());

    let result = open_window(url, auth_token, appearance);
    runtime.block_on(async {
        mcp::unshare(sharing).await;
        if tokio::time::timeout(Duration::from_secs(2), transport.shutdown())
            .await
            .is_err()
        {
            tracing::warn!("embedded server did not stop within 2s");
        }
    });
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}

fn open_window(url: String, auth_token: String, appearance: PathBuf) -> CliResult {
    meridian_ui::run(
        meridian_ui::ServerConnection { url, auth_token },
        appearance,
    )
    .map_err(|error| error.to_string().into())
}

async fn serve_command(
    bind: SocketAddr,
    data_dir: Option<PathBuf>,
    auth_token: Option<String>,
    acp_providers: Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    let (runtime, database) = mcp::claim_runtime(&data_dir, acp_providers).await?;
    let sharing = mcp::share(&data_dir, runtime.clone()).await;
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
    mcp::unshare(sharing).await;
    transport.shutdown().await?;
    Ok(())
}

async fn build_runtime(
    data_dir: &std::path::Path,
    acp_providers: Vec<String>,
) -> Result<(Runtime, PathBuf), Box<dyn std::error::Error>> {
    let database = data_dir.join("state.sqlite");
    let store = Store::open(&database).await?;
    let (providers, launches) = build_providers(data_dir, acp_providers)?;
    // Turn snapshots are how the Turns list sees edits no agent reported.
    let checkpoints = std::env::var("MERIDIAN_CHECKPOINTS").as_deref() != Ok("0");
    let runtime =
        Runtime::with_workspace(store, providers, data_dir.to_owned(), checkpoints).await?;
    runtime.protect_launch_agents(launches).await;
    enable_delegation(&runtime).await;
    Ok((runtime, database))
}

/// Gives ACP agents Meridian's sub-agents. The app works without them, so a
/// failure is only logged.
async fn enable_delegation(runtime: &Runtime) {
    let enabled = match std::env::current_exe() {
        Ok(program) => {
            let relay = RelayCommand {
                program: program.to_string_lossy().into_owned(),
                args: vec!["mcp-delegate".to_owned()],
            };
            runtime.enable_delegation(relay).await
        }
        Err(error) => Err(error),
    };
    if let Err(error) = enabled {
        tracing::warn!(%error, "sub-agents run by Meridian are unavailable");
    }
}

fn build_providers(
    data_dir: &std::path::Path,
    acp_providers: Vec<String>,
) -> Result<(ProviderRegistry, Vec<LaunchAgent>), Box<dyn std::error::Error>> {
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ReplayProvider::default()));
    let catalog = Catalog::from_env();
    let file = ProvidersFile::load(&data_dir.join("providers.json"))?;
    for agent in catalog.resolve_all(&file) {
        if let Some(driver) = catalog.driver(&agent, &file) {
            tracing::info!(instance = %agent.id, protocol = ?agent.protocol, "registered agent");
            providers.register(driver);
        }
    }
    let mut launches = Vec::new();
    for spec in acp_providers {
        let mut config = parse_acp_provider(&spec)?;
        launches.push(LaunchAgent {
            id: config.instance_id.clone(),
            name: config.display_name.clone(),
            command: config.program.clone(),
            args: config.args.clone(),
        });
        config.env.push((
            "PATH".to_owned(),
            catalog.search_path().to_string_lossy().into_owned(),
        ));
        tracing::info!(instance = %config.instance_id, program = %config.program, "registered ACP provider");
        providers.register(Arc::new(AcpProvider::new(config)));
    }
    Ok((providers, launches))
}

fn doctor_command(data_dir: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    let config_path = data_dir.join("providers.json");
    let file = ProvidersFile::load(&config_path)?;
    meridian_provider::agents::check_file(&file)?;
    let catalog = Catalog::from_env();
    let inventory = meridian_provider::agents::inventory(&catalog, &file, &[], None);
    println!("meridian doctor");
    println!("  data dir: {}", data_dir.display());
    println!("  provider config: {}", config_path.display());
    println!("  replay: available (offline test provider)");
    for agent in inventory.agents {
        let mark = if agent.ready { "ok" } else { "--" };
        println!(
            "  [{mark}] {:<16} {:<18} {:<16} {}",
            agent.id, agent.name, agent.status, agent.install_hint
        );
    }
    Ok(())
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

fn parse_access(name: &str) -> Result<RuntimeMode, String> {
    serde_json::from_value(name.into()).map_err(|_| "unknown access mode".to_owned())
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
        display_name: instance_id.trim().to_owned(),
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
