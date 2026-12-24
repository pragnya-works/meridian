//! `meridian mcp` where processes cannot share a runtime yet. It owns the
//! database itself, so it runs only while the desktop does not.

use crate::{CliResult, build_runtime, default_data_dir};
use meridian_core::domain::RuntimeMode;
use meridian_mcp::McpServer;
use meridian_server::Runtime;
use std::path::{Path, PathBuf};

pub async fn run(
    data_dir: Option<PathBuf>,
    acp_providers: Vec<String>,
    max_access: RuntimeMode,
) -> CliResult {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    let (runtime, _) = build_runtime(&data_dir, acp_providers).await?;
    McpServer::new(runtime, max_access)
        .serve(tokio::io::stdin(), tokio::io::stdout())
        .await?;
    Ok(())
}

pub async fn host(_data_dir: Option<PathBuf>, _acp_providers: Vec<String>) -> CliResult {
    Err("MCP hosts need Unix sockets".into())
}

pub async fn claim_runtime(
    data_dir: &Path,
    acp_providers: Vec<String>,
) -> CliResult<(Runtime, PathBuf)> {
    build_runtime(data_dir, acp_providers).await
}

pub async fn share(_data_dir: &Path, _runtime: Runtime) -> Option<()> {
    None
}

pub async fn unshare(_sharing: Option<()>) {}
