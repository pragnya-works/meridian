use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub(super) enum Entry {
    File { content: Vec<u8>, executable: bool },
    Link(PathBuf),
}

pub(super) fn files(folder: &Path) -> BTreeMap<PathBuf, Entry> {
    let mut found = BTreeMap::new();
    walk(folder, folder, &mut found);
    found
}

fn walk(top: &Path, folder: &Path, found: &mut BTreeMap<PathBuf, Entry>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap();
        if name == ".git" || (name == "secret.env" && !tracked(top, &path)) {
            continue;
        }
        let kind = fs::symlink_metadata(&path).unwrap();
        let held = if kind.is_dir() {
            walk(top, &path, found);
            continue;
        } else if kind.is_symlink() {
            Entry::Link(fs::read_link(&path).unwrap())
        } else {
            Entry::File {
                content: fs::read(&path).unwrap(),
                executable: executable(&kind),
            }
        };
        found.insert(path.strip_prefix(top).unwrap().to_owned(), held);
    }
}

fn tracked(top: &Path, path: &Path) -> bool {
    let listed = std::process::Command::new("git")
        .args(["ls-files", "--error-unmatch", "--"])
        .arg(path)
        .current_dir(top)
        .output()
        .unwrap();
    listed.status.success()
}

#[cfg(unix)]
fn executable(kind: &fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&kind.permissions()) & 0o100 != 0
}

#[cfg(not(unix))]
fn executable(_: &fs::Metadata) -> bool {
    false
}
