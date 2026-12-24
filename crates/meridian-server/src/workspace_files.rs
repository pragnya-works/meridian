//! Reads files out of a thread's workspace for the file inspector: text in
//! any common encoding, and raster images the desktop can decode.

use crate::{Runtime, RuntimeError, RuntimeResult};
use base64::Engine;
use file_format::FileFormat;
use meridian_core::domain::ThreadState;
use meridian_core::ids::ThreadId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub mod folders;

/// Text files larger than this are not sent to the UI at all.
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Images larger than this are not sent to the UI at all.
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// Image types the desktop decodes itself.
const PREVIEW_IMAGES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/bmp",
    "image/tiff",
    "image/x-icon",
    "image/vnd.microsoft.icon",
];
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
    Text {
        contents: String,
        truncated: bool,
    },
    /// Base64 `data`, so the bytes survive the JSON transport.
    Image {
        media_type: String,
        data: String,
        size: u64,
    },
    NotText,
    TooLarge,
}

impl Runtime {
    /// Reads one file for the thread. Relative paths resolve inside the
    /// workspace the thread runs in and must not escape it. An absolute path
    /// is read only when the thread's own activity names it, such as a file
    /// an agent wrote to a temporary folder.
    pub async fn workspace_file(&self, input: WorkspaceFileInput) -> RuntimeResult<WorkspaceFile> {
        let path = if Path::new(&input.path).is_absolute() {
            let state = self.load_thread(input.thread_id).await?;
            if !mentions(&state, &input.path) {
                return Err(invalid_path(
                    "Meridian only opens files outside the workspace that this thread used",
                ));
            }
            Path::new(&input.path)
                .canonicalize()
                .map_err(|error| invalid_path(&format!("file is not readable: {error}")))?
        } else {
            let Some(root) = self.thread_workspace(input.thread_id).await? else {
                return Err(RuntimeError::WorkspaceFile("thread is missing".to_owned()));
            };
            resolve_inside(&root, &input.path)?
        };
        // Path resolution above is metadata-only. The bytes can be several
        // megabytes, so they leave the async runtime's worker threads.
        tokio::task::spawn_blocking(move || read_workspace_file(&path))
            .await
            .map_err(|_| RuntimeError::WorkerStopped)?
    }

    /// Resolves the directory the thread works in: its managed worktree when
    /// it has one, else the project's workspace root.
    async fn thread_workspace(&self, thread_id: ThreadId) -> RuntimeResult<Option<PathBuf>> {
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

/// Whether a tool call, reply or message in the thread names the path.
fn mentions(state: &ThreadState, path: &str) -> bool {
    fn names(value: &Value, path: &str) -> bool {
        match value {
            Value::String(text) => text.contains(path),
            Value::Array(values) => values.iter().any(|value| names(value, path)),
            Value::Object(fields) => fields
                .iter()
                .any(|(key, value)| key.contains(path) || names(value, path)),
            _ => false,
        }
    }
    state.turn_items.iter().any(|item| {
        item.text.as_deref().is_some_and(|text| text.contains(path))
            || item
                .payload
                .as_ref()
                .is_some_and(|payload| names(payload, path))
    }) || state
        .messages
        .iter()
        .any(|message| message.text.contains(path))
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
    if metadata.len() > MAX_IMAGE_BYTES {
        return Ok(WorkspaceFile::TooLarge);
    }
    let bytes = std::fs::read(path)
        .map_err(|error| invalid_path(&format!("file is not readable: {error}")))?;
    let format = FileFormat::from_bytes(&bytes);
    let media_type = format.media_type();
    if PREVIEW_IMAGES.contains(&media_type) {
        return Ok(WorkspaceFile::Image {
            media_type: media_type.to_owned(),
            size: bytes.len() as u64,
            data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        });
    }
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Ok(WorkspaceFile::TooLarge);
    }
    Ok(match decode_text(&bytes) {
        Some(contents) => truncate(contents),
        None => WorkspaceFile::NotText,
    })
}

/// Decodes UTF-8 (with or without a byte order mark) and UTF-16 with a byte
/// order mark. Other bytes count as text when they hold no NUL, as git
/// decides; characters outside UTF-8 then show as replacement characters.
fn decode_text(bytes: &[u8]) -> Option<String> {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unit(*pair))
            .collect::<Vec<_>>();
        String::from_utf16(&units).ok()
    };
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => Some(String::from_utf8_lossy(rest).into_owned()),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => Some(text.to_owned()),
            Err(_) if !bytes.contains(&0) => Some(String::from_utf8_lossy(bytes).into_owned()),
            Err(_) => None,
        },
    }
}

/// Caps text at `TRUNCATE_BYTES`, cutting on a character boundary.
fn truncate(mut contents: String) -> WorkspaceFile {
    let truncated = contents.len() > TRUNCATE_BYTES;
    if truncated {
        let mut end = TRUNCATE_BYTES;
        while !contents.is_char_boundary(end) {
            end -= 1;
        }
        contents.truncate(end);
    }
    WorkspaceFile::Text {
        contents,
        truncated,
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
    fn detects_images_by_content_and_decodes_common_text_encodings() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        // The name does not decide the kind; the bytes do.
        std::fs::write(root.join("shot.dat"), png).unwrap();
        assert_eq!(
            read_workspace_file(&root.join("shot.dat")).unwrap(),
            WorkspaceFile::Image {
                media_type: "image/png".into(),
                data: base64::engine::general_purpose::STANDARD.encode(png),
                size: png.len() as u64,
            }
        );
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
        std::fs::write(root.join("logo.svg"), svg).unwrap();
        let utf16 = [
            &[0xFF, 0xFE][..],
            &"héllo"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        ]
        .concat();
        std::fs::write(root.join("utf16.txt"), utf16).unwrap();
        std::fs::write(root.join("bom.md"), b"\xEF\xBB\xBF# Title").unwrap();
        std::fs::write(root.join("latin1.txt"), b"caf\xE9").unwrap();
        for (name, expected) in [
            ("logo.svg", svg),
            ("utf16.txt", "héllo"),
            ("bom.md", "# Title"),
            ("latin1.txt", "caf\u{FFFD}"),
        ] {
            assert_eq!(
                read_workspace_file(&root.join(name)).unwrap(),
                WorkspaceFile::Text {
                    contents: expected.to_owned(),
                    truncated: false,
                },
                "{name}"
            );
        }
    }

    #[test]
    fn absolute_paths_must_be_named_by_the_thread() {
        use chrono::Utc;
        use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
        use meridian_core::ids::TurnItemId;

        let tool = |payload: Value| TurnItem {
            id: TurnItemId::new(),
            thread_id: ThreadId::new(),
            run_id: None,
            parent_item_id: None,
            ordinal: 1,
            kind: TurnItemKind::ToolCall,
            status: TurnItemStatus::Completed,
            title: None,
            text: None,
            payload: Some(payload),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let state = ThreadState {
            turn_items: vec![
                tool(serde_json::json!({"locations": [{"path": "/tmp/snap/crop.png"}]})),
                tool(serde_json::json!({"changes": {"/tmp/out/notes.md": {"diff": ""}}})),
            ],
            ..Default::default()
        };
        assert!(mentions(&state, "/tmp/snap/crop.png"));
        assert!(mentions(&state, "/tmp/out/notes.md"));
        assert!(!mentions(&state, "/etc/passwd"));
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
