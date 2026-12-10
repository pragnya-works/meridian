//! File uploads are validated before admission; the outbox owns host copies.

use base64::{Engine, engine::general_purpose::STANDARD};
use file_format::{FileFormat, Kind};
use meridian_core::domain::{Attachment, Message};
use meridian_core::ids::MessageId;
use meridian_provider::ProviderAttachment;
use meridian_store::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const MAX_FILES: usize = 8;
pub const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_MESSAGE_BYTES: usize = 20 * 1024 * 1024;
pub const LIMITS: &str = "Up to 8 files, 16 MiB per file and 20 MiB total. No video.";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachmentUpload {
    pub name: String,
    pub data_base64: String,
}

fn suffix(name: &str) -> Option<&str> {
    let (_, ext) = name.rsplit_once('.')?;
    (!ext.is_empty() && ext.len() <= 16 && ext.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then_some(ext)
}

pub fn validate_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || name.chars().any(|ch| {
            ch.is_control()
                || matches!(ch, '/' | '\\' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err("Attachment names must be plain file names (up to 255 bytes).".into());
    }
    if suffix(name.trim_end_matches(['.', ' '])).is_some_and(|ext| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "mp4"
                | "m4v"
                | "mov"
                | "qt"
                | "webm"
                | "mkv"
                | "avi"
                | "wmv"
                | "flv"
                | "f4v"
                | "mpeg"
                | "mpg"
                | "mpe"
                | "mpv"
                | "m2v"
                | "m2ts"
                | "mts"
                | "3gp"
                | "3g2"
                | "ogv"
                | "vob"
                | "rm"
                | "rmvb"
                | "asf"
                | "mxf"
                | "dv"
                | "h264"
                | "h265"
                | "hevc"
                | "av1"
        )
    }) {
        return Err("Video attachments are not supported.".into());
    }
    Ok(())
}

impl AttachmentUpload {
    pub fn from_bytes(name: &str, bytes: &[u8], remaining: usize) -> Result<(Self, usize), String> {
        validate_name(name)?;
        if bytes.len() > remaining.min(MAX_FILE_BYTES) {
            return Err(format!(
                "“{name}” exceeds the file or message size limit. {LIMITS}"
            ));
        }
        Ok((
            Self {
                name: name.to_owned(),
                data_base64: STANDARD.encode(bytes),
            },
            bytes.len(),
        ))
    }

    /// Runs on the desktop's background worker. Never sends the source path.
    pub fn read(path: &Path, remaining: usize) -> Result<(Self, usize), String> {
        let (name, bytes) = read_file(path, remaining)?;
        Self::from_bytes(&name, &bytes, remaining)
    }
}

pub fn read_file(path: &Path, remaining: usize) -> Result<(String, Vec<u8>), String> {
    read_attachment(path, remaining, None)?.ok_or_else(|| "Could not read the attachment.".into())
}

/// Read an attachment only when its header matches a lightweight check.
pub fn read_file_if(
    path: &Path,
    remaining: usize,
    accept: &dyn Fn(&[u8]) -> bool,
) -> Result<Option<(String, Vec<u8>)>, String> {
    read_attachment(path, remaining, Some(accept))
}

type HeaderCheck<'a> = &'a dyn Fn(&[u8]) -> bool;

fn read_attachment(
    path: &Path,
    remaining: usize,
    accept: Option<HeaderCheck<'_>>,
) -> Result<Option<(String, Vec<u8>)>, String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Choose a file with a valid Unicode name.")?;
    validate_name(name)?;
    let file = open_regular(path)
        .map_err(|_| format!("Could not read “{name}”. Choose a regular file."))?;
    let max = remaining.min(MAX_FILE_BYTES);
    let before = file
        .metadata()
        .map_err(|_| "Could not inspect the attachment.")?;
    let size = before.len();
    if size > max as u64 {
        return Err(format!(
            "“{name}” exceeds the file or message size limit. {LIMITS}"
        ));
    }
    let mut header = [0; 64];
    let mut header_len = 0;
    if let Some(accept) = accept {
        header_len = header.len().min(size as usize);
        (&file)
            .read_exact(&mut header[..header_len])
            .map_err(|_| format!("Could not read “{name}”."))?;
        if !accept(&header[..header_len]) {
            return Ok(None);
        }
    }
    let mut bytes = Vec::with_capacity(size as usize);
    bytes.extend_from_slice(&header[..header_len]);
    (&file)
        .take((max - header_len) as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| format!("Could not read “{name}”."))?;
    if bytes.len() > max {
        return Err(format!(
            "“{name}” exceeds the file or message size limit. {LIMITS}"
        ));
    }
    let after = file
        .metadata()
        .map_err(|_| "Could not inspect the attachment.")?;
    if after.len() != size || after.modified().ok() != before.modified().ok() {
        return Err(format!(
            "“{name}” changed while reading it. Try sending it again."
        ));
    }
    Ok(Some((name.to_owned(), bytes)))
}

fn open_regular(path: &Path) -> std::io::Result<File> {
    use std::io::ErrorKind;
    fn not_file() -> std::io::Error {
        std::io::Error::new(ErrorKind::InvalidInput, "not a regular file")
    }
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(not_file());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(not_file());
    }
    Ok(file)
}

pub(crate) fn decode(
    files: Vec<AttachmentUpload>,
) -> Result<(Vec<Attachment>, Vec<Vec<u8>>), String> {
    if files.len() > MAX_FILES {
        return Err(LIMITS.into());
    }
    let mut remaining = MAX_MESSAGE_BYTES;
    files
        .into_iter()
        .map(|file| {
            validate_name(&file.name)?;
            let limit = remaining.min(MAX_FILE_BYTES);
            if file.data_base64.len() > limit.div_ceil(3) * 4 {
                return Err(LIMITS.into());
            }
            let data = STANDARD
                .decode(file.data_base64)
                .map_err(|_| "Attachment data must be valid base64.")?;
            if data.len() > limit {
                return Err(LIMITS.into());
            }
            remaining -= data.len();
            let format = FileFormat::from_bytes(&data);
            if format.kind() == Kind::Video || format.media_type().starts_with("video/") {
                return Err("Video attachments are not supported.".into());
            }
            let attachment = Attachment {
                name: file.name,
                media_type: format.media_type().to_owned(),
                size: data.len(),
                sha256: hex::encode(Sha256::digest(&data)),
            };
            Ok((attachment, data))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|files| files.into_iter().unzip())
}

pub(crate) struct AttachmentCache {
    root: PathBuf,
    _tempdir: Option<tempfile::TempDir>,
}

impl AttachmentCache {
    pub fn new(path: Option<PathBuf>) -> std::io::Result<Self> {
        match path {
            Some(root) => Ok(Self {
                root,
                _tempdir: None,
            }),
            None => {
                let mut builder = tempfile::Builder::new();
                builder.prefix("meridian-attachments-");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    builder.permissions(fs::Permissions::from_mode(0o700));
                }
                let dir = builder.tempdir()?;
                Ok(Self {
                    root: dir.path().canonicalize()?,
                    _tempdir: Some(dir),
                })
            }
        }
    }

    /// Removes the copies made for these messages' attachments.
    pub fn forget(&self, message_ids: &[MessageId]) -> std::io::Result<()> {
        let prefixes = message_ids
            .iter()
            .map(cache_prefix)
            .collect::<std::collections::HashSet<_>>();
        if prefixes.is_empty() {
            return Ok(());
        }
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if name
                .to_str()
                .and_then(|name| name.split_once('-'))
                .is_some_and(|(prefix, _)| prefixes.contains(prefix))
                && let Err(error) = fs::remove_file(entry.path())
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(error);
            }
        }
        Ok(())
    }

    pub async fn materialize(
        &self,
        store: &Store,
        message: &Message,
    ) -> Result<Vec<ProviderAttachment>, String> {
        let mut result = Vec::with_capacity(message.attachments.len());
        for (index, meta) in message.attachments.iter().enumerate() {
            let data = store
                .attachment_bytes(message.id.clone(), index)
                .await
                .map_err(|_| "Could not load the saved attachment.")?;
            let root = self.root.clone();
            // Message IDs are client-supplied. Never use them as path components.
            let mut name = format!("{}-{index}", cache_prefix(&message.id));
            let ext = match meta.media_type.as_str() {
                "image/png" => Some("png"),
                "image/jpeg" => Some("jpg"),
                "application/pdf" => Some("pdf"),
                _ => suffix(&meta.name),
            };
            if let Some(ext) = ext {
                name.push('.');
                name.push_str(ext);
            }
            let path = tokio::task::spawn_blocking(move || materialize(&root, &name, &data))
                .await
                .map_err(|_| "Could not prepare the attachment file.")?
                .map_err(|_| "Could not prepare the attachment file on the Meridian host.")?;
            result.push(ProviderAttachment {
                metadata: meta.clone(),
                path,
            });
        }
        Ok(result)
    }
}

pub(crate) fn cache_prefix(message_id: &MessageId) -> String {
    hex::encode(Sha256::digest(message_id.as_str()))
}

fn materialize(root: &Path, name: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(root) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let info = fs::symlink_metadata(root)?;
    if !info.is_dir() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if info.permissions().mode() & 0o077 != 0 {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
    }
    let path = root.join(name);
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(data)?;
    file.persist(&path).map_err(|error| error.error)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upload(name: &str, len: usize) -> AttachmentUpload {
        AttachmentUpload {
            name: name.to_owned(),
            data_base64: STANDARD.encode(vec![0; len]),
        }
    }

    #[test]
    fn decode_rejects_one_byte_past_the_file_limit() {
        let error = decode(vec![upload("oversize.bin", MAX_FILE_BYTES + 1)]).unwrap_err();
        assert_eq!(error, LIMITS);
    }

    #[test]
    fn decode_rejects_one_byte_past_the_message_limit() {
        let first_len = MAX_MESSAGE_BYTES - MAX_FILE_BYTES + 1;
        let remaining = MAX_MESSAGE_BYTES - first_len;
        let error = decode(vec![
            upload("first.bin", first_len),
            upload("second.bin", remaining + 1),
        ])
        .unwrap_err();
        assert_eq!(error, LIMITS);
    }
}
