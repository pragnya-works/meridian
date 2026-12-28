use super::within::{Link, Within};
use std::ffi::OsString;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub(super) fn restore(from: &Path, to: &Path) -> Result<(), String> {
    match look(from)? {
        Some(_) => folder_over(from, to, Within::Files),
        None => Ok(()),
    }
}

pub(super) fn folder_over(from: &Path, to: &Path, within: Within) -> Result<(), String> {
    Walk::default().folder(from, to, within)
}

pub(super) fn entry_over(from: &Path, to: &Path, within: Within) -> Result<(), String> {
    Walk::default().entry(from, to, within)
}

#[derive(Default)]
struct Walk {
    entered_by_link: Vec<PathBuf>,
}

impl Walk {
    fn folder(&mut self, from: &Path, to: &Path, within: Within) -> Result<(), String> {
        create(to)?;
        for name in names(from)? {
            self.entry(&from.join(&name), &to.join(&name), within)?;
        }
        as_private_as(from, to)
    }

    fn entry(&mut self, from: &Path, to: &Path, within: Within) -> Result<(), String> {
        let name = from.file_name().unwrap_or_default();
        if within.leaves_out(name) {
            return Ok(());
        }
        let kind = std::fs::symlink_metadata(from).map_err(|error| failure(from, &error))?;
        if kind.is_symlink() {
            match within.link(name) {
                Link::Kept => {}
                Link::Followed => return self.behind_link(from, to, within),
                Link::LeftOut => return Ok(()),
            }
        }
        if kind.is_dir() {
            self.folder(from, to, within.entering(from))
        } else {
            file_over(from, &kind, to, within)
        }
    }

    fn behind_link(&mut self, from: &Path, to: &Path, within: Within) -> Result<(), String> {
        let real = match std::fs::canonicalize(from) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            real => real.map_err(|error| failure(from, &error))?,
        };
        let kind = std::fs::symlink_metadata(&real).map_err(|error| failure(from, &error))?;
        if !kind.is_dir() {
            return file_over(&real, &kind, to, within);
        }
        let around = from.parent().map(std::fs::canonicalize);
        let holds_itself =
            around.is_some_and(|around| around.is_ok_and(|at| at.starts_with(&real)));
        if holds_itself || self.entered_by_link.contains(&real) {
            return Ok(());
        }
        self.entered_by_link.push(real.clone());
        self.folder(&real, to, within.entering(from))?;
        self.entered_by_link.pop();
        Ok(())
    }
}

fn file_over(from: &Path, kind: &Metadata, to: &Path, within: Within) -> Result<(), String> {
    if !kind.is_file() && !kind.is_symlink() {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        create(parent)?;
    }
    make_way(to)?;
    let copied = if kind.is_symlink() {
        link(from, to)
    } else if within == Within::Objects && kind.permissions().readonly() {
        std::fs::hard_link(from, to).or_else(|_| std::fs::copy(from, to).map(drop))
    } else {
        std::fs::copy(from, to).map(drop)
    };
    copied.map_err(|error| failure(from, &error))
}

pub(super) fn look(path: &Path) -> Result<Option<Metadata>, String> {
    match std::fs::symlink_metadata(path) {
        Ok(found) => Ok(Some(found)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(error) => Err(failure(path, &error)),
    }
}

pub(super) fn names(folder: &Path) -> Result<Vec<OsString>, String> {
    let entries = std::fs::read_dir(folder).map_err(|error| failure(folder, &error))?;
    entries
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<_, _>>()
        .map_err(|error| failure(folder, &error))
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
        Err(error) if error.kind() != ErrorKind::NotFound => Err(failure(to, &error)),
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
