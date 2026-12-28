use std::ffi::{OsStr, OsString};
use std::path::Path;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Within {
    Files,
    Database,
    Objects,
}

impl Within {
    fn entering(self, folder: &Path) -> Self {
        let named = |name: &str| folder.file_name().is_some_and(|found| found == name);
        match self {
            Self::Files if named(".git") && folder.join("HEAD").is_file() => Self::Database,
            Self::Database if named("objects") => Self::Objects,
            Self::Database if named("hooks") => Self::Files,
            within => within,
        }
    }

    fn leaves_out(self, name: &OsStr) -> bool {
        let held_by_git = name == "gc.pid" || name.as_encoded_bytes().ends_with(b".lock");
        self != Self::Files && held_by_git
    }

    fn follows_links(self, name: &OsStr) -> bool {
        self != Self::Files && name != "HEAD"
    }
}

pub(super) fn restore(from: &Path, to: &Path) -> Result<(), String> {
    if from.exists() {
        folder_over(from, to, Within::Files)?;
    }
    Ok(())
}

pub(super) fn folder_over(from: &Path, to: &Path, within: Within) -> Result<(), String> {
    create(to)?;
    for name in names(from)? {
        entry_over(&from.join(&name), &to.join(&name), within)?;
    }
    as_private_as(from, to)
}

pub(super) fn names(folder: &Path) -> Result<Vec<OsString>, String> {
    let entries = std::fs::read_dir(folder).map_err(|error| failure(folder, &error))?;
    entries
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<_, _>>()
        .map_err(|error| failure(folder, &error))
}

pub(super) fn entry_over(from: &Path, to: &Path, within: Within) -> Result<(), String> {
    let name = from.file_name().unwrap_or_default();
    if within.leaves_out(name) {
        return Ok(());
    }
    let mut real = from.to_owned();
    let mut kind = std::fs::symlink_metadata(from).map_err(|error| failure(from, &error))?;
    if kind.is_symlink() && within.follows_links(name) {
        real = match std::fs::canonicalize(from) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            target => target.map_err(|error| failure(from, &error))?,
        };
        kind = std::fs::symlink_metadata(&real).map_err(|error| failure(from, &error))?;
    }
    if kind.is_dir() {
        return folder_over(&real, to, within.entering(from));
    }
    if let Some(parent) = to.parent() {
        create(parent)?;
    }
    make_way(to)?;
    let copied = if kind.is_symlink() {
        link(&real, to)
    } else if kind.is_file() && within == Within::Objects && kind.permissions().readonly() {
        std::fs::hard_link(&real, to).or_else(|_| std::fs::copy(&real, to).map(drop))
    } else if kind.is_file() {
        std::fs::copy(&real, to).map(drop)
    } else {
        Ok(())
    };
    copied.map_err(|error| failure(from, &error))
}

#[cfg(unix)]
fn link(from: &Path, to: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
}

#[cfg(not(unix))]
fn link(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to).map(drop)
}

fn make_way(to: &Path) -> Result<(), String> {
    let cleared = if is_folder(to) {
        std::fs::remove_dir_all(to)
    } else {
        std::fs::remove_file(to)
    };
    match cleared {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(failure(to, &error)),
        _ => Ok(()),
    }
}

pub(super) fn is_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

pub(super) fn create(folder: &Path) -> Result<(), String> {
    if std::fs::symlink_metadata(folder).is_ok_and(|found| !found.is_dir()) {
        std::fs::remove_file(folder).map_err(|error| failure(folder, &error))?;
    }
    std::fs::create_dir_all(folder).map_err(|error| failure(folder, &error))
}

#[cfg(unix)]
pub(super) fn as_private_as(from: &Path, to: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).map(|found| found.permissions().mode());
    let narrowed = mode(from)
        .and_then(|from| mode(to).map(|to| (to & from & 0o777) | 0o700))
        .map(PermissionsExt::from_mode);
    narrowed
        .and_then(|mode| std::fs::set_permissions(to, mode))
        .map_err(|error| failure(to, &error))
}

#[cfg(not(unix))]
pub(super) fn as_private_as(_: &Path, _: &Path) -> Result<(), String> {
    Ok(())
}

pub(super) fn failure(path: &Path, error: &std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

pub(super) fn private_folder(path: &Path) -> std::io::Result<()> {
    if let Some(above) = path.parent() {
        std::fs::create_dir_all(above)?;
    }
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(path)
}
