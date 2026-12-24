use crate::{CliResult, build_runtime};
use meridian_core::domain::RuntimeMode;
use meridian_mcp::McpServer;
use std::path::Path;

pub async fn run(
    data_dir: &Path,
    acp_providers: Vec<String>,
    max_access: RuntimeMode,
) -> CliResult {
    let (runtime, _) = build_runtime(data_dir, acp_providers).await?;
    McpServer::new(runtime, max_access)
        .serve(tokio::io::stdin(), tokio::io::stdout())
        .await?;
    Ok(())
}
