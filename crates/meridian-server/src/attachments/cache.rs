use super::{open_regular, suffix};
use meridian_core::domain::Message;
use meridian_core::ids::MessageId;
use meridian_provider::ProviderAttachment;
use meridian_store::Store;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use tokio::sync::RwLock;

const HASH_LENGTH: usize = 64;
const COMPARED_AT_ONCE: usize = 64 * 1024;
#[cfg(unix)]
const READ_ONLY: u32 = 0o400;

pub(crate) struct AttachmentCache {
    root: PathBuf,
    in_use: RwLock<()>,
    _tempdir: Option<tempfile::TempDir>,
}

impl AttachmentCache {
    pub fn new(path: Option<PathBuf>) -> std::io::Result<Self> {
        let (root, tempdir) = match path {
            Some(root) => (root, None),
            None => {
                let mut builder = tempfile::Builder::new();
                builder.prefix("meridian-attachments-");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    builder.permissions(fs::Permissions::from_mode(0o700));
                }
                let dir = builder.tempdir()?;
                (dir.path().canonicalize()?, Some(dir))
            }
        };
        Ok(Self {
            root,
            in_use: RwLock::default(),
            _tempdir: tempdir,
        })
    }

    pub fn old_name(message_id: &MessageId) -> String {
        hex::encode(Sha256::digest(message_id.as_str()))
    }

    pub async fn materialize(
        &self,
        store: &Store,
        message: &Message,
    ) -> Result<Vec<ProviderAttachment>, String> {
        let _kept = self.in_use.read().await;
        let mut result = Vec::with_capacity(message.attachments.len());
        for (index, meta) in message.attachments.iter().enumerate() {
            let data = store
                .attachment_bytes(message.id.clone(), index)
                .await
                .map_err(|_| "Could not load the saved attachment.")?;
            let root = self.root.clone();
            let extension = match meta.media_type.as_str() {
                "image/png" => Some("png"),
                "image/jpeg" => Some("jpg"),
                "application/pdf" => Some("pdf"),
                _ => suffix(&meta.name),
            }
            .map(str::to_owned);
            let path = tokio::task::spawn_blocking(move || {
                let mut name = hex::encode(Sha256::digest(&data));
                if let Some(extension) = extension {
                    name.push('.');
                    name.push_str(&extension);
                }
                place(&root, &name, &data)
            })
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

    pub async fn forget(&self, store: &Store, message_ids: &[MessageId]) -> Result<(), String> {
        let _alone = self.in_use.write().await;
        let old_names = message_ids.iter().map(Self::old_name).collect();
        let root = self.root.clone();
        let found = blocking(move || Files::in_folder(&root, &old_names)).await?;
        let hashes = found.shared.iter().map(|(sha256, _)| sha256.clone());
        let unused = store.unused_attachments(hashes.collect()).await;
        let unused = unused.map_err(|error| error.to_string())?;
        blocking(move || found.remove(&unused)).await
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, String> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[derive(Default)]
struct Files {
    old: Vec<PathBuf>,
    shared: Vec<(String, PathBuf)>,
}

impl Files {
    fn in_folder(root: &Path, old_names: &HashSet<String>) -> std::io::Result<Self> {
        let mut found = Self::default();
        let entries = match fs::read_dir(root) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(found),
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if let Some((message, _)) = name.split_once('-') {
                if old_names.contains(message) {
                    found.old.push(entry.path());
                }
                continue;
            }
            let sha256 = name.split_once('.').map_or(name, |(sha256, _)| sha256);
            if sha256.len() == HASH_LENGTH {
                found.shared.push((sha256.to_owned(), entry.path()));
            }
        }
        Ok(found)
    }

    fn remove(self, unused: &HashSet<String>) -> std::io::Result<()> {
        let shared = self.shared.into_iter();
        let shared = shared.filter_map(|(sha256, path)| unused.contains(&sha256).then_some(path));
        let mut result = Ok(());
        for path in self.old.into_iter().chain(shared) {
            if let Err(error) = fs::remove_file(path)
                && error.kind() != ErrorKind::NotFound
            {
                result = Err(error);
            }
        }
        result
    }
}

fn place(root: &Path, name: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    private_folder(root)?;
    let path = root.join(name);
    if is_intact(&path, data) {
        return Ok(path);
    }
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(READ_ONLY))?;
    }
    file.persist(&path).map_err(|error| error.error)?;
    Ok(path)
}

fn private_folder(root: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(root) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let info = fs::symlink_metadata(root)?;
    if !info.is_dir() {
        return Err(ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if info.permissions().mode() & 0o077 != 0 {
            return Err(ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

fn is_intact(path: &Path, data: &[u8]) -> bool {
    let Ok(mut file) = open_regular(path) else {
        return false;
    };
    let Ok(info) = file.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if info.permissions().mode() & 0o777 != READ_ONLY {
            return false;
        }
    }
    if info.len() != data.len() as u64 {
        return false;
    }
    let mut found = vec![0; COMPARED_AT_ONCE.min(data.len())];
    data.chunks(COMPARED_AT_ONCE).all(|expected| {
        let found = &mut found[..expected.len()];
        file.read_exact(found).is_ok() && found == expected
    })
}

#[cfg(test)]
mod tests;
