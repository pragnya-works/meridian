//! Reads text files out of a thread's workspace for the file inspector.

use crate::{Runtime, RuntimeError, RuntimeResult};
use meridian_core::ids::ThreadId;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Files larger than this are not sent to the UI at all.
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Text files larger than this are truncated before they cross the wire.
const TRUNCATE_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileInput {
    pub thread_id: ThreadId,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceFile {
    Text { contents: String, truncated: bool },
    NotText,
    TooLarge,
}

impl Runtime {
    /// Reads one file inside the workspace the thread runs in. The path is
    /// relative to the workspace root and must not escape it.
    pub async fn workspace_file(&self, input: WorkspaceFileInput) -> RuntimeResult<WorkspaceFile> {
        let Some(root) = self.local_file_path(input.thread_id).await? else {
            return Err(RuntimeError::WorkspaceFile("thread is missing".to_owned()));
        };
        let path = resolve_inside(&root, &input.path)?;
        read_workspace_file(&path)
    }

    /// Resolves the directory the thread works in: its managed worktree when
    /// it has one, else the project's workspace root.
    pub async fn local_file_path(&self, thread_id: ThreadId) -> RuntimeResult<Option<PathBuf>> {
        let Some(thread) = self.store.get_thread(thread_id).await? else {
            return Ok(None);
        };
        if let Some(worktree) = thread.worktree_path {
            return Ok(Some(PathBuf::from(worktree)));
        }
        let Some(project) = self.store.get_project(thread.project_id).await? else {
            return Ok(None);
        };
        Ok(Some(PathBuf::from(project.workspace_root)))
    }
}

fn resolve_inside(root: &Path, relative: &str) -> RuntimeResult<PathBuf> {
    let relative_path = Path::new(relative);
    if relative_path.is_absolute() {
        return Err(invalid_path("path must be relative to the workspace"));
    }
    if relative_path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(invalid_path("path escapes the workspace"));
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|error| invalid_path(&format!("workspace is not readable: {error}")))?;
    let joined = canonical_root.join(relative_path);
    let canonical = joined
        .canonicalize()
        .map_err(|error| invalid_path(&format!("file is not readable: {error}")))?;
    if !canonical.starts_with(&canonical_root) {
        return Err(invalid_path("path escapes the workspace"));
    }
    Ok(canonical)
}

fn read_workspace_file(path: &Path) -> RuntimeResult<WorkspaceFile> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| invalid_path(&format!("file is not readable: {error}")))?;
    if !metadata.is_file() {
        return Err(invalid_path("path is not a file"));
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Ok(WorkspaceFile::TooLarge);
    }
    let bytes = std::fs::read(path)
        .map_err(|error| invalid_path(&format!("file is not readable: {error}")))?;
    let truncated = bytes.len() > TRUNCATE_BYTES;
    let bytes = if truncated {
        &bytes[..TRUNCATE_BYTES]
    } else {
        &bytes[..]
    };
    match std::str::from_utf8(bytes) {
        Ok(contents) => Ok(WorkspaceFile::Text {
            contents: contents.to_owned(),
            truncated,
        }),
        // Truncating can split a multi-byte character at the boundary; fall
        // back to the largest valid UTF-8 prefix for text files.
        Err(error) if error.valid_up_to() > 0 && truncated => Ok(WorkspaceFile::Text {
            contents: std::str::from_utf8(&bytes[..error.valid_up_to()])
                .map_err(|_| invalid_path("file is not valid UTF-8"))?
                .to_owned(),
            truncated,
        }),
        Err(_) => Ok(WorkspaceFile::NotText),
    }
}

fn invalid_path(message: &str) -> RuntimeError {
    RuntimeError::WorkspaceFile(message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths_that_escape_the_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        assert!(resolve_inside(root, "../outside.txt").is_err());
        assert!(resolve_inside(root, "/etc/passwd").is_err());
        assert!(resolve_inside(root, "a/../../outside.txt").is_err());
    }

    #[test]
    fn reads_text_and_detects_binary() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join("note.txt"), "hello").unwrap();
        std::fs::write(root.join("blob.bin"), [0_u8, 159, 146, 150]).unwrap();
        assert_eq!(
            read_workspace_file(&root.join("note.txt")).unwrap(),
            WorkspaceFile::Text {
                contents: "hello".to_owned(),
                truncated: false,
            }
        );
        assert_eq!(
            read_workspace_file(&root.join("blob.bin")).unwrap(),
            WorkspaceFile::NotText
        );
    }

    #[test]
    fn truncates_large_text_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let big = "x".repeat(TRUNCATE_BYTES + 10);
        std::fs::write(root.join("big.txt"), big).unwrap();
        let WorkspaceFile::Text {
            contents,
            truncated,
        } = read_workspace_file(&root.join("big.txt")).unwrap()
        else {
            panic!("expected text");
        };
        assert!(truncated);
        assert_eq!(contents.len(), TRUNCATE_BYTES);
    }
}
