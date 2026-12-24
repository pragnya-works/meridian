//! Puts recorded files back into a workspace, one at a time and only over the
//! content that was expected there.

use super::staging::path_from_bytes;
use meridian_core::revert::KeptReason;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const LINK: &str = "120000";
const EXECUTABLE: &str = "100755";
const REGULAR: &str = "100644";

/// A file as a snapshot holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub mode: String,
    pub id: String,
}

impl Entry {
    /// Git also has entries that are not files, such as submodules.
    pub(super) fn is_file(&self) -> bool {
        [LINK, EXECUTABLE, REGULAR].contains(&self.mode.as_str())
    }
}

/// Reads recorded contents from one snapshot store. Git stays running
/// between reads: a revert may need thousands.
pub(super) struct Blobs {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Blobs {
    /// `cat_file` is `git cat-file --batch` on the store.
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
        let gone = || "the snapshot of this file is no longer there".to_owned();
        writeln!(self.input, "{id}")
            .and_then(|()| self.input.flush())
            .map_err(|_| gone())?;
        // `<id> blob <size>`, the content, and a line break.
        let mut header = String::new();
        self.output.read_line(&mut header).map_err(|_| gone())?;
        let size = header
            .trim_end()
            .split_once(" blob ")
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

/// What is at a path now.
enum OnDisk {
    Absent,
    File {
        size: u64,
        executable: bool,
    },
    Link(PathBuf),
    /// A folder, or something no snapshot holds.
    Other,
}

/// One file of a workspace.
pub(super) struct Target {
    root: PathBuf,
    /// Relative to the root and without `.` or `..`.
    relative: PathBuf,
}

impl Target {
    /// Refuses a name that would leave the workspace or enter `.git`.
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

    /// Whether every folder on the way is there and is a folder. A link
    /// would lead out of the workspace.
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

    /// Whether a file is there under exactly this name. On a disk that ignores
    /// case, `a.txt` also answers to `A.txt`.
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

    fn holds(&self, entry: Option<&Entry>, blobs: &mut Blobs) -> Result<bool, KeptReason> {
        let failed = |error: std::io::Error| KeptReason::Failed {
            message: error.to_string(),
        };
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
                    // Saves reading a file that has grown huge since.
                    && size == recorded.len() as u64
                    && std::fs::read(self.path()).map_err(failed)? == recorded
            }
        })
    }

    /// Makes the file `to` if it is still `from`. Doing it again changes
    /// nothing.
    pub(super) fn replace(
        &self,
        from: Option<&Entry>,
        to: Option<&Entry>,
        blobs: &mut Blobs,
    ) -> Result<(), KeptReason> {
        if self.holds(to, blobs)? {
            return Ok(());
        }
        if !self.holds(from, blobs)? {
            return Err(KeptReason::ChangedSince);
        }
        let written = match to {
            None => self.remove(),
            Some(entry) => {
                let content = blobs
                    .read(&entry.id)
                    .map_err(|message| KeptReason::Failed { message })?;
                self.write(entry, &content)
            }
        };
        written.map_err(|error| KeptReason::Failed {
            message: error.to_string(),
        })
    }

    /// Removes the file, and the folders that leaves empty: Git and snapshots
    /// do not record those.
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

    /// Creates the folders on the way. Never through a link.
    fn make_folder(&self) -> std::io::Result<PathBuf> {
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
        Ok(folder)
    }

    /// Writes beside the file and swaps it in, so no reader ever sees half
    /// of it and a crash leaves either version.
    fn write(&self, entry: &Entry, content: &[u8]) -> std::io::Result<()> {
        let path = self.path();
        let folder = self.make_folder()?;
        // The same name every time, so a restart cleans up after a crash.
        let scratch = folder.join(format!(".meridian-revert-{}", entry.id));
        match std::fs::remove_file(&scratch) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let swapped =
            create(&scratch, &path, entry, content).and_then(|()| std::fs::rename(&scratch, &path));
        if swapped.is_err() {
            let _ = std::fs::remove_file(&scratch);
        }
        swapped
    }
}

#[cfg(unix)]
fn create(scratch: &Path, path: &Path, entry: &Entry, content: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if entry.mode == LINK {
        return std::os::unix::fs::symlink(path_from_bytes(content), scratch);
    }
    let executable = entry.mode == EXECUTABLE;
    // Snapshots record only whether a file runs. The rest, such as a file
    // kept from other users, stays as the current file has it.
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
        // Opening it left out what the umask leaves out.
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

/// As Git tells it: by the owner's permission.
#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &std::fs::Metadata) -> bool {
    false
}
