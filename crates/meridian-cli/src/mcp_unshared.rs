//! `meridian mcp` on systems where processes cannot share a runtime yet.

use crate::{CliResult, Desktop, build_runtime, default_data_dir, mcp_direct};
use meridian_core::domain::RuntimeMode;
use meridian_server::Runtime;
use std::path::{Path, PathBuf};

pub async fn run(
    data_dir: Option<PathBuf>,
    acp_providers: Vec<String>,
    max_access: RuntimeMode,
) -> CliResult {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    mcp_direct::run(&data_dir, acp_providers, max_access).await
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

pub async fn claim_desktop(data_dir: &Path, acp_providers: Vec<String>) -> CliResult<Desktop<()>> {
    let (runtime, database) = claim_runtime(data_dir, acp_providers).await?;
    Ok(Desktop::Owned(Box::new(runtime), database))
}

pub async fn share(_data_dir: &Path, _runtime: Runtime) -> Option<()> {
    None
}

pub async fn unshare(_sharing: Option<()>) {}
