use super::database::Database;
use super::files::{as_private_as, create, entry_over, is_folder, look, restore};
use super::within::Within;
use crate::worktree::{git, git_bytes};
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
        } else if folder.join(".git").exists() {
            if Database::of(&folder).is_some() {
                found.repositories.push(path);
            }
        } else if has_entries(&folder) {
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
    if let Some(database) = Database::of(from) {
        database.copy(&to.join(".git"))?;
    }
    let files = [
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ];
    let mut folders = BTreeSet::from([PathBuf::new()]);
    let entries = listed(from, &files, &[])?;
    let mut gone = false;
    for entry in &entries {
        let (source, target) = (from.join(entry), to.join(entry));
        if !is_in_folders(from, entry, &mut folders)? || look(&source)?.is_none() {
            gone = true;
            continue;
        }
        if !is_folder(&source) {
            entry_over(&source, &target, Within::Files)?;
        } else if is_repository(&source) {
            copy(&source, &target)?;
        } else {
            restore(&source, &target)?;
        }
    }
    if gone && listed(from, &files, &[])? != entries {
        return Err(format!("{} changed while it was copied", from.display()));
    }
    folders
        .iter()
        .filter(|folder| to.join(folder).is_dir())
        .try_for_each(|folder| as_private_as(&from.join(folder), &to.join(folder)))
}

fn is_in_folders(top: &Path, entry: &Path, known: &mut BTreeSet<PathBuf>) -> Result<bool, String> {
    let above = entry.ancestors().skip(1).collect::<Vec<_>>();
    for folder in above.into_iter().rev() {
        if known.contains(folder) {
            continue;
        }
        if !look(&top.join(folder))?.is_some_and(|found| found.is_dir()) {
            return Ok(false);
        }
        known.insert(folder.to_owned());
    }
    Ok(true)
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
pub(super) fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(<OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes))
}

#[cfg(not(unix))]
pub(super) fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

pub(super) fn is_repository(path: &Path) -> bool {
    is_folder(path)
        && git(path, &["rev-parse", "--show-prefix"]).is_ok_and(|prefix| prefix.trim().is_empty())
}
