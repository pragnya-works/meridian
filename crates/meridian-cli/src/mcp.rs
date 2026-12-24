use crate::{CliResult, Desktop, build_runtime, default_data_dir, mcp_direct};
use meridian_core::domain::RuntimeMode;
use meridian_mcp::sharing::{self, Attachment, Host, Link, Tenure};
use meridian_server::{Runtime, RuntimeError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};

const HANDOVER: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_millis(50);
const UNSHARED: &str = "another Meridian uses this data directory and does not accept MCP clients. Quit it, update Meridian, and try again";

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum HostState {
    Ready,
    Taken,
    Failed(String),
}

pub async fn run(
    data_dir: Option<PathBuf>,
    acp_providers: Vec<String>,
    max_access: RuntimeMode,
) -> CliResult {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    if !sharing::can_share(&data_dir) {
        return mcp_direct::run(&data_dir, acp_providers, max_access).await;
    }
    let connect = async || open(&data_dir, &acp_providers, &max_access).await;
    let link = connect().await?;
    sharing::relay(tokio::io::stdin(), tokio::io::stdout(), link, connect).await?;
    Ok(())
}

async fn open(
    data_dir: &Path,
    acp_providers: &[String],
    max_access: &RuntimeMode,
) -> Result<Link, String> {
    let deadline = Instant::now() + HANDOVER;
    loop {
        let link = sharing::connect(data_dir, max_access.clone())
            .await
            .map_err(|error| error.to_string())?;
        if let Some(link) = link {
            return Ok(link);
        }
        match start_host(data_dir, acp_providers).await {
            HostState::Ready => {}
            HostState::Failed(error) => return Err(error),
            HostState::Taken if Instant::now() >= deadline => return Err(UNSHARED.to_owned()),
            HostState::Taken => sleep(RETRY).await,
        }
    }
}

async fn start_host(data_dir: &Path, acp_providers: &[String]) -> HostState {
    let start = async {
        let mut command = tokio::process::Command::new(std::env::current_exe()?);
        command.arg("mcp-host").arg("--data-dir").arg(data_dir);
        for provider in acp_providers {
            command.arg("--acp").arg(provider);
        }
        let mut host = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let mut state = String::new();
        if let Some(output) = host.stdout.take() {
            BufReader::new(output).read_line(&mut state).await?;
        }
        std::io::Result::Ok(state)
    };
    match start.await {
        Ok(state) => serde_json::from_str(&state)
            .unwrap_or_else(|_| HostState::Failed("the MCP host quit as it started".to_owned())),
        Err(error) => HostState::Failed(format!("could not start the MCP host: {error}")),
    }
}

pub async fn host(data_dir: Option<PathBuf>, acp_providers: Vec<String>) -> CliResult {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    let start = async {
        let (runtime, _) = build_runtime(&data_dir, acp_providers).await?;
        CliResult::Ok(Host::bind(&data_dir, runtime, Tenure::Interim).await?)
    };
    let (state, host) = match start.await {
        Ok(host) => (HostState::Ready, Some(host)),
        Err(error) if is_taken(&*error) => (HostState::Taken, None),
        Err(error) => (HostState::Failed(error.to_string()), None),
    };
    println!("{}", serde_json::to_string(&state)?);
    if let Some(host) = host {
        host.run().await?;
    }
    Ok(())
}

fn is_taken(error: &(dyn std::error::Error + 'static)) -> bool {
    error
        .downcast_ref::<RuntimeError>()
        .is_some_and(RuntimeError::is_already_running)
}

pub async fn claim_runtime(
    data_dir: &Path,
    acp_providers: Vec<String>,
) -> CliResult<(Runtime, PathBuf)> {
    let deadline = Instant::now() + HANDOVER;
    loop {
        match build_runtime(data_dir, acp_providers.clone()).await {
            Err(error) if is_taken(&*error) && Instant::now() < deadline => {
                sharing::take_over(data_dir).await?;
                sleep(RETRY).await;
            }
            result => return result,
        }
    }
}

pub async fn claim_desktop(
    data_dir: &Path,
    acp_providers: Vec<String>,
) -> CliResult<Desktop<Attachment>> {
    if let Some(attachment) = sharing::take_over_or_attach(data_dir).await? {
        let server = attachment.server.clone();
        return Ok(Desktop::Attached {
            url: server.url,
            auth_token: server.auth_token,
            attachment,
        });
    }
    let (runtime, database) = claim_runtime(data_dir, acp_providers).await?;
    Ok(Desktop::Owned(Box::new(runtime), database))
}

pub async fn share(data_dir: &Path, runtime: Runtime) -> Option<JoinHandle<()>> {
    let host = match Host::bind(data_dir, runtime, Tenure::Permanent).await {
        Ok(host) => host,
        Err(error) => {
            tracing::warn!(%error, "MCP clients cannot connect");
            return None;
        }
    };
    Some(tokio::spawn(async move {
        if let Err(error) = host.run().await {
            tracing::warn!(%error, "MCP clients can no longer connect");
        }
    }))
}

pub async fn unshare(sharing: Option<JoinHandle<()>>) {
    if let Some(sharing) = sharing {
        sharing.abort();
        let _ = sharing.await;
    }
}
