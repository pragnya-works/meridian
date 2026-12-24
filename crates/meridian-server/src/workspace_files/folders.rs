#[cfg(test)]
mod tests;

use crate::Runtime;
use crate::error::{RuntimeError, RuntimeResult};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

pub const MAX_QUERY_BYTES: usize = 4096;
pub const MAX_MATCHES: usize = 8;
pub const MAX_RECENT: usize = 5;
const MAX_ENTRIES: usize = 4096;
const MAX_RECENT_ENTRIES: usize = 512;
const MAX_PARENTS: usize = 24;
const RECENT_BUDGET: Duration = Duration::from_millis(250);
const MAX_GIT_POINTER_BYTES: u64 = 1024;
const COMMON_PARENTS: &[&str] = &[
    "",
    "Code",
    "code",
    "Developer",
    "Projects",
    "projects",
    "src",
    "dev",
    "GitHub",
    "github",
    "repos",
    "Repos",
    "workspace",
    "Workspace",
    "Desktop",
    "Documents",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderQuery {
    pub query: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub name: String,
    pub path: String,
    pub repository: bool,
    pub branch: Option<String>,
    pub project: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FolderListing {
    Recent {
        folders: Vec<Folder>,
    },
    Matches {
        exact: Option<Folder>,
        folders: Vec<Folder>,
    },
    Missing {
        nearest: Option<Folder>,
    },
    NotAFolder,
    Unreadable,
}

impl Runtime {
    pub async fn folders(&self, input: FolderQuery) -> RuntimeResult<FolderListing> {
        let roots = self
            .list_projects()
            .await?
            .into_iter()
            .map(|project| PathBuf::from(project.workspace_root))
            .collect::<HashSet<_>>();
        let home = std::env::home_dir();
        tokio::task::spawn_blocking(move || list(&input.query, home.as_deref(), &roots))
            .await
            .map_err(|_| RuntimeError::WorkerStopped)
    }
}

pub fn list(query: &str, home: Option<&Path>, roots: &HashSet<PathBuf>) -> FolderListing {
    if query.len() > MAX_QUERY_BYTES || query.contains('\0') {
        return FolderListing::Missing { nearest: None };
    }
    let projects = projects(roots);
    let query = query.trim();
    if query.is_empty() {
        return FolderListing::Recent {
            folders: recent(home, roots, &projects, Instant::now() + RECENT_BUDGET),
        };
    }
    let Some(path) = resolve(query, home) else {
        return FolderListing::Missing { nearest: None };
    };
    let ends_in_separator = query.ends_with(std::path::is_separator);
    let (parent, prefix) = if ends_in_separator {
        (path.clone(), String::new())
    } else {
        match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => {
                (parent.to_path_buf(), name.to_string_lossy().into_owned())
            }
            _ => (path.clone(), String::new()),
        }
    };
    let exact = path.is_dir().then(|| folder(&path, &projects));
    let entries = match read_folders(&parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            return FolderListing::Unreadable;
        }
        Err(_) => return FolderListing::Missing { nearest: None },
    };
    let hidden = prefix.starts_with('.');
    let wanted = prefix.to_lowercase();
    let mut matches = entries
        .iter()
        .filter(|name| hidden || !name.starts_with('.'))
        .filter(|name| name.to_lowercase().starts_with(&wanted))
        .filter(|name| exact.is_none() || **name != prefix)
        .collect::<Vec<_>>();
    matches.sort_by_cached_key(|name| (name.to_lowercase(), (*name).clone()));
    matches.truncate(MAX_MATCHES);
    let folders = matches
        .into_iter()
        .map(|name| folder(&parent.join(name), &projects))
        .collect::<Vec<_>>();
    if exact.is_some() || !folders.is_empty() {
        return FolderListing::Matches { exact, folders };
    }
    if path.exists() {
        return FolderListing::NotAFolder;
    }
    let nearest = nearest(
        &prefix,
        entries.iter().filter(|name| !name.starts_with('.')),
    )
    .map(|name| folder(&parent.join(name), &projects));
    FolderListing::Missing { nearest }
}

fn resolve(query: &str, home: Option<&Path>) -> Option<PathBuf> {
    let rest = query.strip_prefix('~');
    match rest {
        Some("") => home.map(Path::to_path_buf),
        Some(rest) if rest.starts_with(std::path::is_separator) => {
            Some(home?.join(rest.trim_start_matches(std::path::is_separator)))
        }
        Some(_) => None,
        None if Path::new(query).is_absolute() => Some(PathBuf::from(query)),
        None => Some(home?.join(query)),
    }
}

fn read_folders(parent: &Path) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(parent)?.take(MAX_ENTRIES) {
        let Ok(entry) = entry else { continue };
        if !is_folder(&entry) {
            continue;
        }
        if let Ok(name) = entry.file_name().into_string() {
            names.push(name);
        }
    }
    Ok(names)
}

fn is_folder(entry: &fs::DirEntry) -> bool {
    match entry.file_type() {
        Ok(kind) if kind.is_dir() => true,
        Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
        _ => false,
    }
}

#[cfg(unix)]
type FolderId = (u64, u64);

#[cfg(unix)]
fn folder_id(path: &Path) -> Option<FolderId> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
type FolderId = PathBuf;

#[cfg(not(unix))]
fn folder_id(path: &Path) -> Option<FolderId> {
    fs::canonicalize(path).ok()
}

fn projects(roots: &HashSet<PathBuf>) -> HashMap<FolderId, &Path> {
    roots
        .iter()
        .filter_map(|root| Some((folder_id(root)?, root.as_path())))
        .collect()
}

fn folder(path: &Path, projects: &HashMap<FolderId, &Path>) -> Folder {
    let repository = git_dir(path);
    let root = folder_id(path).and_then(|id| projects.get(&id).copied());
    Folder {
        name: path.file_name().map_or_else(
            || path.to_string_lossy().into_owned(),
            |name| name.to_string_lossy().into_owned(),
        ),
        path: root.unwrap_or(path).to_string_lossy().into_owned(),
        branch: repository.as_deref().and_then(branch),
        repository: repository.is_some(),
        project: root.is_some(),
    }
}

fn git_dir(path: &Path) -> Option<PathBuf> {
    let dot = path.join(".git");
    let metadata = fs::symlink_metadata(&dot).ok()?;
    if metadata.is_dir() {
        return Some(dot);
    }
    if !metadata.is_file() {
        return None;
    }
    let pointer = read_short(&dot)?;
    let target = pointer.trim().strip_prefix("gitdir:")?.trim();
    let target = path.join(target);
    target.is_dir().then_some(target)
}

fn branch(git_dir: &Path) -> Option<String> {
    let head = read_short(&git_dir.join("HEAD"))?;
    let name = head.trim().strip_prefix("ref:")?.trim();
    let name = name.strip_prefix("refs/heads/")?;
    (!name.is_empty()).then(|| name.to_owned())
}

fn read_short(path: &Path) -> Option<String> {
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_GIT_POINTER_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

fn recent(
    home: Option<&Path>,
    roots: &HashSet<PathBuf>,
    projects: &HashMap<FolderId, &Path>,
    deadline: Instant,
) -> Vec<Folder> {
    let mut parents = Vec::new();
    let mut seen = HashSet::new();
    let mut sorted_roots = roots.iter().collect::<Vec<_>>();
    sorted_roots.sort();
    let candidates = sorted_roots
        .into_iter()
        .filter_map(|root| root.parent().map(Path::to_path_buf))
        .chain(
            home.into_iter()
                .flat_map(|home| COMMON_PARENTS.iter().map(move |name| home.join(name))),
        );
    for parent in candidates {
        if parents.len() == MAX_PARENTS {
            break;
        }
        let Some(id) = folder_id(&parent) else {
            continue;
        };
        if seen.insert(id) {
            parents.push(parent);
        }
    }
    let mut found = Vec::new();
    let mut listed = HashSet::new();
    'parents: for parent in parents {
        let Ok(entries) = fs::read_dir(&parent) else {
            continue;
        };
        for entry in entries.take(MAX_RECENT_ENTRIES) {
            if Instant::now() >= deadline {
                break 'parents;
            }
            let Ok(entry) = entry else { continue };
            let hidden = entry.file_name().to_string_lossy().starts_with('.');
            if hidden || !is_folder(&entry) {
                continue;
            }
            let path = entry.path();
            let Some(id) = folder_id(&path) else {
                continue;
            };
            if projects.contains_key(&id) || !listed.insert(id) {
                continue;
            }
            if let Some(git) = git_dir(&path) {
                found.push((activity(&git), path));
            }
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found
        .into_iter()
        .take(MAX_RECENT)
        .map(|(_, path)| folder(&path, projects))
        .collect()
}

fn activity(git_dir: &Path) -> SystemTime {
    ["index", "HEAD"]
        .iter()
        .filter_map(|name| fs::metadata(git_dir.join(name)).ok()?.modified().ok())
        .max()
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn nearest<'a>(typed: &str, names: impl Iterator<Item = &'a String>) -> Option<&'a String> {
    let typed = typed.to_lowercase().chars().collect::<Vec<_>>();
    if typed.is_empty() || typed.len() > 255 {
        return None;
    }
    let limit = (typed.len() / 3).clamp(1, 2);
    names
        .filter_map(|name| {
            let candidate = name.to_lowercase().chars().collect::<Vec<_>>();
            let distance = edit_distance(&typed, &candidate, limit)?;
            Some((distance, name))
        })
        .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)))
        .map(|(_, name)| name)
}

fn edit_distance(a: &[char], b: &[char], limit: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > limit {
        return None;
    }
    let mut previous = (0..=b.len()).collect::<Vec<_>>();
    let mut current = vec![0; b.len() + 1];
    for (i, left) in a.iter().enumerate() {
        current[0] = i + 1;
        let mut best = current[0];
        for (j, right) in b.iter().enumerate() {
            let substitute = previous[j] + usize::from(left != right);
            current[j + 1] = substitute.min(previous[j + 1] + 1).min(current[j] + 1);
            best = best.min(current[j + 1]);
        }
        if best > limit {
            return None;
        }
        std::mem::swap(&mut previous, &mut current);
    }
    let distance = previous[b.len()];
    (distance <= limit).then_some(distance)
}
