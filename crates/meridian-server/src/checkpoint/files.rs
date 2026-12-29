use super::staging::path_from_bytes;
use meridian_core::revert::KeptReason;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const LINK: &str = "120000";
const EXECUTABLE: &str = "100755";
const REGULAR: &str = "100644";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub mode: String,
    pub id: String,
}

impl Entry {
    pub(super) fn is_file(&self) -> bool {
        [LINK, EXECUTABLE, REGULAR].contains(&self.mode.as_str())
    }
}

pub(super) struct Blobs {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Blobs {
    pub(super) fn open(mut cat_file: Command) -> Result<Self, String> {
        let mut child = cat_file
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("failed to run git: {error}"))?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("failed to talk to git".to_owned());
        };
        Ok(Self {
            child,
            input,
            output: BufReader::new(output),
        })
    }

    pub(super) fn read(&mut self, id: &str) -> Result<Vec<u8>, String> {
        self.object(id, " blob ")
    }

    pub(super) fn object(&mut self, id: &str, kind: &str) -> Result<Vec<u8>, String> {
        if !matches!(id.len(), 40 | 64) || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Invalid snapshot id.".into());
        }
        let gone = || "the snapshot of this file is no longer there".to_owned();
        writeln!(self.input, "{id}")
            .and_then(|()| self.input.flush())
            .map_err(|_| gone())?;
        let mut header = String::new();
        self.output.read_line(&mut header).map_err(|_| gone())?;
        let size = header
            .trim_end()
            .split_once(kind)
            .and_then(|(_, size)| size.parse::<u64>().ok())
            .ok_or_else(gone)?;
        let mut content = Vec::new();
        self.output
            .by_ref()
            .take(size)
            .read_to_end(&mut content)
            .map_err(|_| gone())?;
        let mut end = [0];
        self.output.read_exact(&mut end).map_err(|_| gone())?;
        if content.len() as u64 == size {
            Ok(content)
        } else {
            Err(gone())
        }
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum OnDisk {
    Absent,
    File { size: u64, executable: bool },
    Link(PathBuf),
    Other,
}

pub(super) struct Target {
    root: PathBuf,
    relative: PathBuf,
}

impl Target {
    pub(super) fn new(root: &Path, name: &[u8]) -> Option<Self> {
        let relative = path_from_bytes(name).into_owned();
        let inside = relative.components().all(
            |part| matches!(part, Component::Normal(name) if !name.eq_ignore_ascii_case(".git")),
        );
        (inside && !name.is_empty()).then(|| Self {
            root: root.to_owned(),
            relative,
        })
    }

    fn path(&self) -> PathBuf {
        self.root.join(&self.relative)
    }

    fn reachable(&self) -> std::io::Result<bool> {
        let mut folder = self.root.clone();
        for part in self.relative.parent().into_iter().flat_map(Path::iter) {
            folder.push(part);
            match std::fs::symlink_metadata(&folder) {
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => return Ok(false),
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    fn on_disk(&self) -> std::io::Result<OnDisk> {
        if !self.reachable()? {
            return Ok(OnDisk::Absent);
        }
        let metadata = match std::fs::symlink_metadata(self.path()) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(OnDisk::Absent),
            Err(error) => return Err(error),
        };
        Ok(if metadata.is_symlink() {
            OnDisk::Link(std::fs::read_link(self.path())?)
        } else if metadata.is_file() {
            OnDisk::File {
                size: metadata.len(),
                executable: is_executable(&metadata),
            }
        } else {
            OnDisk::Other
        })
    }

    pub(super) fn is_occupied(&self) -> bool {
        if !matches!(self.on_disk(), Ok(OnDisk::File { .. } | OnDisk::Link(_))) {
            return false;
        }
        let path = self.path();
        let Some(folder) = path.parent() else {
            return false;
        };
        std::fs::read_dir(folder).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| Some(entry.file_name().as_os_str()) == path.file_name())
        })
    }

    pub(super) fn holds(
        &self,
        entry: Option<&Entry>,
        blobs: &mut Blobs,
    ) -> Result<bool, KeptReason> {
        let now = self.on_disk().map_err(failed)?;
        let Some(entry) = entry else {
            return Ok(matches!(now, OnDisk::Absent));
        };
        let recorded = blobs
            .read(&entry.id)
            .map_err(|message| KeptReason::Failed { message })?;
        Ok(match now {
            OnDisk::Absent | OnDisk::Other => false,
            OnDisk::Link(to) => entry.mode == LINK && to == *path_from_bytes(&recorded),
            OnDisk::File { size, executable } => {
                entry.mode != LINK
                    && (cfg!(not(unix)) || executable == (entry.mode == EXECUTABLE))
                    && size == recorded.len() as u64
                    && std::fs::read(self.path()).map_err(failed)? == recorded
            }
        })
    }

    pub(super) fn replace(
        &self,
        from: Option<&Entry>,
        to: Option<&Entry>,
        blobs: &mut Blobs,
        may_write: impl Fn() -> bool,
    ) -> Result<(), KeptReason> {
        if self.holds(to, blobs)? {
            return Ok(());
        }
        if !may_write() {
            return Err(KeptReason::HistoryChanged);
        }
        if !self.holds(from, blobs)? {
            return Err(KeptReason::ChangedSince);
        }
        match to {
            None if !may_write() => Err(KeptReason::HistoryChanged),
            None => self.remove().map_err(failed),
            Some(entry) => {
                let content = blobs
                    .read(&entry.id)
                    .map_err(|message| KeptReason::Failed { message })?;
                self.write(entry, &content, may_write)
            }
        }
    }

    pub(super) fn scratch(&self, entry: &Entry) -> PathBuf {
        let relative = self.relative.to_string_lossy();
        let name = super::stable_key(&format!("{relative}\0{}", entry.id));
        self.path()
            .with_file_name(format!(".meridian-revert-{name}"))
    }

    fn remove(&self) -> std::io::Result<()> {
        std::fs::remove_file(self.path())?;
        let mut folder = self.relative.parent();
        while let Some(inside) = folder.filter(|folder| !folder.as_os_str().is_empty()) {
            if std::fs::remove_dir(self.root.join(inside)).is_err() {
                break;
            }
            folder = inside.parent();
        }
        Ok(())
    }

    fn make_folder(&self) -> std::io::Result<()> {
        let mut folder = self.root.clone();
        for part in self.relative.parent().into_iter().flat_map(Path::iter) {
            folder.push(part);
            match std::fs::symlink_metadata(&folder) {
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => {
                    let message = format!("{} is not a folder", folder.display());
                    return Err(std::io::Error::other(message));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    std::fs::create_dir(&folder)?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn write(
        &self,
        entry: &Entry,
        content: &[u8],
        may_write: impl Fn() -> bool,
    ) -> Result<(), KeptReason> {
        self.make_folder().map_err(failed)?;
        let (path, scratch) = (self.path(), self.scratch(entry));
        if cut_off(&scratch, entry, content) {
            std::fs::remove_file(&scratch).map_err(failed)?;
        }
        if let Err(error) = create(&scratch, &path, entry, content) {
            if error.kind() != ErrorKind::AlreadyExists {
                let _ = std::fs::remove_file(&scratch);
            }
            return Err(failed(error));
        }
        let swapped = if may_write() {
            std::fs::rename(&scratch, &path).map_err(failed)
        } else {
            Err(KeptReason::HistoryChanged)
        };
        if swapped.is_err() {
            let _ = std::fs::remove_file(&scratch);
        }
        swapped
    }
}

fn cut_off(scratch: &Path, entry: &Entry, content: &[u8]) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(scratch) else {
        return false;
    };
    if entry.mode == LINK {
        std::fs::read_link(scratch).is_ok_and(|to| to == *path_from_bytes(content))
    } else {
        metadata.is_file()
            && std::fs::read(scratch).is_ok_and(|written| content.starts_with(&written))
    }
}

fn failed(error: std::io::Error) -> KeptReason {
    KeptReason::Failed {
        message: error.to_string(),
    }
}

#[cfg(unix)]
fn create(scratch: &Path, path: &Path, entry: &Entry, content: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if entry.mode == LINK {
        return std::os::unix::fs::symlink(path_from_bytes(content), scratch);
    }
    let executable = entry.mode == EXECUTABLE;
    let current = std::fs::symlink_metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map(|current| current.permissions().mode() & 0o777)
        .map(|mode| match executable {
            true => mode | ((mode & 0o444) >> 2),
            false => mode & !0o111,
        });
    let new = if executable { 0o777 } else { 0o666 };
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(current.unwrap_or(new))
        .open(scratch)?;
    file.write_all(content)?;
    match current {
        Some(mode) => file.set_permissions(std::fs::Permissions::from_mode(mode)),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn create(scratch: &Path, _path: &Path, entry: &Entry, content: &[u8]) -> std::io::Result<()> {
    if entry.mode == LINK {
        return Err(std::io::Error::other("links cannot be restored here"));
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(scratch)?
        .write_all(content)
}

#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &std::fs::Metadata) -> bool {
    false
}
