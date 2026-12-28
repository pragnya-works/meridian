use super::git;
use crate::worktree::git_bytes;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Replaced {
    pub forgotten: Vec<PathBuf>,
    pub repositories: Vec<PathBuf>,
}

pub(super) fn replaced(top: &Path, envs: &[(&str, &OsStr)]) -> Result<Replaced, String> {
    let changed = [
        "diff",
        "-z",
        "--name-only",
        "--no-renames",
        "--ignore-submodules=none",
        "--diff-filter=DT",
    ];
    let mut found = Replaced::default();
    let staged = listed(top, &["ls-files", "-z", "--stage"], envs)?;
    for path in taken_over(top, &staged) {
        found.forgotten.push(path.clone());
        found.repositories.push(path);
    }
    for path in listed(top, &changed, envs)? {
        if is_repository(&top.join(&path)) {
            found.forgotten.push(path.clone());
            found.repositories.push(path);
        }
    }
    for path in staged
        .iter()
        .filter_map(|entry| staged_path(entry, b"160000 "))
    {
        let folder = top.join(&path);
        if folder.join(".git").is_dir() {
            found.forgotten.push(path.clone());
            found.repositories.push(path);
        } else if !folder.join(".git").exists() && has_entries(&folder) {
            found.forgotten.push(path);
        }
    }
    Ok(found)
}

fn has_entries(folder: &Path) -> bool {
    is_folder(folder) && std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_some())
}

fn taken_over(top: &Path, staged: &[PathBuf]) -> Vec<PathBuf> {
    let folders = staged
        .iter()
        .filter_map(|entry| staged_path(entry, b""))
        .flat_map(|path| {
            let above = path.ancestors().skip(1).map(Path::to_path_buf);
            above
                .filter(|folder| !folder.as_os_str().is_empty())
                .collect::<Vec<_>>()
        })
        .collect::<BTreeSet<_>>();
    let mut found: Vec<PathBuf> = Vec::new();
    for folder in folders {
        if found.iter().any(|outer| folder.starts_with(outer)) {
            continue;
        }
        let path = top.join(&folder);
        let linked = folder
            .ancestors()
            .filter(|above| !above.as_os_str().is_empty())
            .any(|above| !is_folder(&top.join(above)));
        if !linked && path.join(".git").is_dir() && is_repository(&path) {
            found.push(folder);
        }
    }
    found
}

fn staged_path(entry: &Path, mode: &[u8]) -> Option<PathBuf> {
    let entry = entry.as_os_str().as_encoded_bytes();
    let path = entry.iter().position(|byte| *byte == b'\t')? + 1;
    entry.starts_with(mode).then(|| path_of(&entry[path..]))
}

pub(super) fn untracked(top: &Path, envs: &[(&str, &OsStr)]) -> Result<Vec<PathBuf>, String> {
    let others = ["ls-files", "-z", "--others", "--exclude-standard"];
    let mut found = listed(top, &others, envs)?;
    found.retain(|path| path.as_os_str().as_encoded_bytes().ends_with(b"/"));
    Ok(found)
}

pub(super) fn copy(from: &Path, to: &Path) -> Result<(), String> {
    create(to)?;
    let database = from.join(".git");
    if database.is_dir() {
        restore(&database, &to.join(".git"))?;
    }
    let files = [
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ];
    for entry in listed(from, &files, &[])? {
        let (source, target) = (from.join(&entry), to.join(&entry));
        if !is_folder(&source) {
            entry_over(&source, &target)?;
        } else if is_repository(&source) {
            copy(&source, &target)?;
        } else {
            restore(&source, &target)?;
        }
    }
    Ok(())
}

pub(super) fn restore(from: &Path, to: &Path) -> Result<(), String> {
    let entries = match std::fs::read_dir(from) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        entries => entries.map_err(|error| failure(from, &error))?,
    };
    create(to)?;
    for entry in entries {
        let entry = entry.map_err(|error| failure(from, &error))?;
        entry_over(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

fn listed(folder: &Path, args: &[&str], envs: &[(&str, &OsStr)]) -> Result<Vec<PathBuf>, String> {
    let output = git_bytes(folder, args, envs)?;
    Ok(output
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(path_of)
        .collect())
}

#[cfg(unix)]
fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(<OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

fn is_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

fn is_repository(path: &Path) -> bool {
    is_folder(path)
        && git(path, &["rev-parse", "--show-prefix"]).is_ok_and(|prefix| prefix.trim().is_empty())
}

fn entry_over(from: &Path, to: &Path) -> Result<(), String> {
    let kind = match std::fs::symlink_metadata(from) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        metadata => metadata.map_err(|error| failure(from, &error))?,
    };
    if kind.is_dir() {
        return restore(from, to);
    }
    if let Some(parent) = to.parent() {
        create(parent)?;
    }
    match std::fs::remove_file(to) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(failure(to, &error));
        }
        _ => {}
    }
    let copied = if kind.is_symlink() {
        link(from, to)
    } else if kind.is_file() {
        std::fs::copy(from, to).map(drop)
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

fn create(folder: &Path) -> Result<(), String> {
    if std::fs::symlink_metadata(folder).is_ok_and(|found| !found.is_dir()) {
        std::fs::remove_file(folder).map_err(|error| failure(folder, &error))?;
    }
    std::fs::create_dir_all(folder).map_err(|error| failure(folder, &error))
}

fn failure(path: &Path, error: &std::io::Error) -> String {
    format!("{}: {error}", path.display())
}
