//! The file access an agent has through the client: reads and writes of the
//! workspace, and reads of what the user attached.

use super::TurnState;
use super::wire::{invalid_params, io_error, normalize};
use meridian_acp::JsonRpcError;
use meridian_core::domain::RuntimeMode;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const MAX_READ_BYTES: u64 = 8 * 1024 * 1024;

impl TurnState {
    fn resolve_path(&self, params: &Value) -> Result<PathBuf, JsonRpcError> {
        let raw = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_params("path is required"))?;
        let path = Path::new(raw);
        if !path.is_absolute() {
            return Err(invalid_params("path must be absolute"));
        }
        let path = normalize(path);
        if self.runtime_mode != RuntimeMode::FullAccess
            && !path.starts_with(normalize(&self.workspace_root))
        {
            return Err(JsonRpcError {
                code: -32602,
                message: format!(
                    "{} is outside the workspace; full access is required",
                    path.display()
                ),
                data: None,
            });
        }
        Ok(path)
    }

    pub(super) async fn read_text_file(&self, params: &Value) -> Result<Value, JsonRpcError> {
        let attachment = params
            .get("path")
            .and_then(Value::as_str)
            .map(Path::new)
            .filter(|path| self.attachment_paths.iter().any(|file| file == path));
        let path = match attachment {
            Some(path)
                if tokio::fs::symlink_metadata(path)
                    .await
                    .map_err(io_error)?
                    .is_file() =>
            {
                path.to_path_buf()
            }
            Some(_) => return Err(invalid_params("attachment is not a regular file")),
            None => self.resolve_path(params)?,
        };
        let metadata = tokio::fs::metadata(&path).await.map_err(io_error)?;
        if metadata.len() > MAX_READ_BYTES {
            return Err(invalid_params("file is larger than 8 MiB"));
        }
        let content = tokio::fs::read_to_string(&path).await.map_err(io_error)?;
        let line = params
            .get("line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let limit = params
            .get("limit")
            .and_then(Value::as_u64)
            .map(|limit| limit as usize);
        let content = if line == 1 && limit.is_none() {
            content
        } else {
            content
                .split_inclusive('\n')
                .skip(line - 1)
                .take(limit.unwrap_or(usize::MAX))
                .collect()
        };
        Ok(json!({ "content": content }))
    }

    pub(super) async fn write_text_file(&self, params: &Value) -> Result<Value, JsonRpcError> {
        let path = self.resolve_path(params)?;
        let content = params
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_params("content is required"))?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(io_error)?;
        }
        tokio::fs::write(&path, content).await.map_err(io_error)?;
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_removes_parent_traversal() {
        assert_eq!(
            normalize(Path::new("/work/project/../../etc/passwd")),
            PathBuf::from("/etc/passwd")
        );
    }
}
