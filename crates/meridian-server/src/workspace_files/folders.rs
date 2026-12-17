//! Folders a new project can open: what a typed path names or completes to,
//! and the repositories the user worked in most recently.
//!
//! Every lookup is bounded: it reads one directory for a typed path and a
//! fixed set of parent directories for recent repositories, stops after a
//! fixed number of entries or a deadline, and runs on a blocking worker.

use crate::{Runtime, RuntimeError, RuntimeResult};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Longest query read at all; longer text names no folder.
pub const MAX_QUERY_BYTES: usize = 4096;
/// Completions listed for one typed path.
pub const MAX_MATCHES: usize = 8;
/// Recent repositories listed when nothing is typed.
pub const MAX_RECENT: usize = 5;
/// Directory entries read from any one directory.
const MAX_ENTRIES: usize = 4096;
/// Directory entries read from one parent while looking for recent work.
const MAX_RECENT_ENTRIES: usize = 512;
/// Parent directories searched for recent work.
const MAX_PARENTS: usize = 24;
/// How long the recent-work search may take, so a slow disk or network
/// mount cannot hold the popover open on an empty list.
const RECENT_BUDGET: Duration = Duration::from_millis(250);
/// Bytes read from a `.git` file or `HEAD`; both are one short line.
const MAX_GIT_POINTER_BYTES: u64 = 1024;
/// Where people commonly keep repositories, under the home directory.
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
    /// A path as typed: absolute, `~`-relative, or relative to the home
    /// directory. Empty asks for recent repositories.
    pub query: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub name: String,
    /// Absolute, the way a project's workspace root stores it.
    pub path: String,
    /// The folder is the root of a Git repository or worktree.
    pub repository: bool,
    /// The checked-out branch, when the repository is on one.
    pub branch: Option<String>,
    /// A project already opens this folder.
    pub project: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FolderListing {
    /// Nothing typed: repositories with the most recent Git activity that
    /// no project opens yet.
    Recent { folders: Vec<Folder> },
    /// `exact` is the folder the path itself names; `folders` are the other
    /// folders it completes to, best first.
    Matches {
        exact: Option<Folder>,
        folders: Vec<Folder>,
    },
    /// Nothing is at the path. `nearest` is a sibling whose name is a likely
    /// typo of the one typed.
    Missing { nearest: Option<Folder> },
    /// The path names a file.
    NotAFolder,
    /// The directory the path points into cannot be read.
    Unreadable,
}

impl Runtime {
    /// Answers the add-project popover for one query.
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

/// The listing for `query`, with `~` and relative paths resolved against
/// `home` and folders in `roots` marked as projects.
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
            // The filesystem root names itself and completes to its children.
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

/// Expands `~` and resolves a relative path against the home directory.
fn resolve(query: &str, home: Option<&Path>) -> Option<PathBuf> {
    let rest = query.strip_prefix('~');
    match rest {
        Some("") => home.map(Path::to_path_buf),
        Some(rest) if rest.starts_with(std::path::is_separator) => {
            Some(home?.join(rest.trim_start_matches(std::path::is_separator)))
        }
        // `~user` is another account's home; it is not resolved.
        Some(_) => None,
        None if Path::new(query).is_absolute() => Some(PathBuf::from(query)),
        None => Some(home?.join(query)),
    }
}

/// Names of the directories in `parent`, at most [`MAX_ENTRIES`] of them.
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

/// A directory, or a link to one.
fn is_folder(entry: &fs::DirEntry) -> bool {
    match entry.file_type() {
        Ok(kind) if kind.is_dir() => true,
        Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
        _ => false,
    }
}

/// What makes two paths the same folder. A case-insensitive volume, such as
/// the default macOS one, and symbolic links give one folder many spellings,
/// so folders are told apart by the directory itself, never by the path.
#[cfg(unix)]
type FolderId = (u64, u64);

/// The device and inode of the directory `path` leads to, links followed.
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

/// The project roots that exist, by folder, each with the path its project
/// stores.
fn projects(roots: &HashSet<PathBuf>) -> HashMap<FolderId, &Path> {
    roots
        .iter()
        .filter_map(|root| Some((folder_id(root)?, root.as_path())))
        .collect()
}

/// The folder at `path`. A folder a project opens is reported at the path
/// the project stores, however `path` spells it.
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

/// The Git directory of a repository or worktree rooted at `path`.
fn git_dir(path: &Path) -> Option<PathBuf> {
    let dot = path.join(".git");
    let metadata = fs::symlink_metadata(&dot).ok()?;
    if metadata.is_dir() {
        return Some(dot);
    }
    if !metadata.is_file() {
        return None;
    }
    // A worktree or submodule points at its Git directory from a file.
    let pointer = read_short(&dot)?;
    let target = pointer.trim().strip_prefix("gitdir:")?.trim();
    let target = path.join(target);
    target.is_dir().then_some(target)
}

/// The branch `HEAD` is on; none while detached.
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

/// Repositories next to the user's projects and in the usual places under
/// the home directory, most recently active first. Each folder is searched
/// and listed once however many of those paths lead to it.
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

/// When Git last changed the repository: the index moves on staging,
/// commits and checkouts; `HEAD` on commits and branch switches.
fn activity(git_dir: &Path) -> SystemTime {
    ["index", "HEAD"]
        .iter()
        .filter_map(|name| fs::metadata(git_dir.join(name)).ok()?.modified().ok())
        .max()
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

/// The name closest to `typed` within a typo's distance, if any.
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

/// Levenshtein distance, or none once it must exceed `limit`.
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn repository(path: &Path, branch: &str) {
        fs::create_dir_all(path.join(".git")).unwrap();
        fs::write(
            path.join(".git/HEAD"),
            format!("ref: refs/heads/{branch}\n"),
        )
        .unwrap();
    }

    fn names(folders: &[Folder]) -> Vec<&str> {
        folders.iter().map(|folder| folder.name.as_str()).collect()
    }

    #[test]
    fn a_prefix_completes_to_sibling_folders_with_their_branches() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code");
        repository(&code.join("atlas"), "main");
        repository(&code.join("atlas-marketing"), "dev");
        fs::create_dir_all(code.join("attic-scripts")).unwrap();
        fs::create_dir_all(code.join(".atlas-cache")).unwrap();
        fs::write(code.join("atlas.txt"), "not a folder").unwrap();
        fs::create_dir_all(code.join("beta")).unwrap();

        let FolderListing::Matches { exact, folders } =
            list("~/Code/at", Some(home.path()), &HashSet::new())
        else {
            panic!("expected matches");
        };
        assert_eq!(exact, None);
        assert_eq!(
            names(&folders),
            ["atlas", "atlas-marketing", "attic-scripts"]
        );
        assert_eq!(folders[0].branch.as_deref(), Some("main"));
        assert!(folders[0].repository);
        assert_eq!(folders[1].branch.as_deref(), Some("dev"));
        assert!(!folders[2].repository);
        assert_eq!(folders[2].branch, None);
        assert_eq!(
            Path::new(&folders[0].path),
            code.join("atlas").as_path(),
            "paths are absolute"
        );
    }

    #[test]
    fn a_full_name_is_the_exact_folder_and_siblings_still_complete() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code");
        repository(&code.join("atlas"), "main");
        fs::create_dir_all(code.join("atlas-marketing")).unwrap();
        let roots = HashSet::from([code.join("atlas")]);

        let FolderListing::Matches { exact, folders } =
            list("~/Code/atlas", Some(home.path()), &roots)
        else {
            panic!("expected matches");
        };
        let exact = exact.unwrap();
        assert_eq!(exact.name, "atlas");
        assert!(exact.project, "an open project is marked");
        assert_eq!(names(&folders), ["atlas-marketing"]);
        assert!(!folders[0].project);

        // A trailing separator names the folder itself and lists its children.
        fs::create_dir_all(code.join("atlas/src")).unwrap();
        let FolderListing::Matches { exact, folders } =
            list("~/Code/atlas/", Some(home.path()), &roots)
        else {
            panic!("expected matches");
        };
        assert_eq!(exact.unwrap().name, "atlas");
        assert_eq!(names(&folders), ["src"], "hidden .git stays out");
    }

    #[test]
    fn hidden_folders_complete_only_from_a_dot() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join(".config")).unwrap();
        fs::create_dir_all(home.path().join("code")).unwrap();
        let FolderListing::Matches { folders, .. } = list("~/", Some(home.path()), &HashSet::new())
        else {
            panic!("expected matches");
        };
        assert_eq!(names(&folders), ["code"]);
        let FolderListing::Matches { folders, .. } =
            list("~/.c", Some(home.path()), &HashSet::new())
        else {
            panic!("expected matches");
        };
        assert_eq!(names(&folders), [".config"]);
    }

    #[test]
    fn matches_are_capped_and_ordered_case_insensitively() {
        let home = tempfile::tempdir().unwrap();
        for index in 0..MAX_MATCHES + 3 {
            fs::create_dir_all(home.path().join(format!("p{index:02}"))).unwrap();
        }
        fs::create_dir_all(home.path().join("P-upper")).unwrap();
        let FolderListing::Matches { folders, .. } = list("p", Some(home.path()), &HashSet::new())
        else {
            panic!("expected matches");
        };
        assert_eq!(folders.len(), MAX_MATCHES);
        assert_eq!(folders[0].name, "P-upper", "case does not split the order");
        assert_eq!(folders[1].name, "p00");
    }

    #[test]
    fn a_typo_suggests_the_nearest_sibling_and_a_file_is_not_a_folder() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code");
        repository(&code.join("atlas"), "main");
        fs::write(code.join("notes.md"), "file").unwrap();

        let FolderListing::Missing { nearest } =
            list("~/Code/atlass", Some(home.path()), &HashSet::new())
        else {
            panic!("expected a missing folder");
        };
        assert_eq!(nearest.unwrap().name, "atlas");
        assert_eq!(
            list("~/Code/zzzzzz", Some(home.path()), &HashSet::new()),
            FolderListing::Missing { nearest: None }
        );
        assert_eq!(
            list("~/Code/notes.md", Some(home.path()), &HashSet::new()),
            FolderListing::NotAFolder
        );
        assert_eq!(
            list("~/Nowhere/at", Some(home.path()), &HashSet::new()),
            FolderListing::Missing { nearest: None }
        );
    }

    #[test]
    fn worktree_pointers_and_detached_heads_resolve() {
        let home = tempfile::tempdir().unwrap();
        let main = home.path().join("main");
        repository(&main, "main");
        let linked = home.path().join("linked");
        fs::create_dir_all(main.join(".git/worktrees/linked")).unwrap();
        fs::write(
            main.join(".git/worktrees/linked/HEAD"),
            "ref: refs/heads/feature\n",
        )
        .unwrap();
        fs::create_dir_all(&linked).unwrap();
        fs::write(
            linked.join(".git"),
            "gitdir: ../main/.git/worktrees/linked\n",
        )
        .unwrap();
        let detached = home.path().join("detached");
        repository(&detached, "main");
        fs::write(detached.join(".git/HEAD"), "0123456789abcdef\n").unwrap();

        let roots = HashMap::new();
        let linked = folder(&linked, &roots);
        assert!(linked.repository);
        assert_eq!(linked.branch.as_deref(), Some("feature"));
        let detached = folder(&detached, &roots);
        assert!(detached.repository);
        assert_eq!(detached.branch, None);
        let dangling = home.path().join("dangling");
        fs::create_dir_all(&dangling).unwrap();
        fs::write(dangling.join(".git"), "gitdir: ../missing\n").unwrap();
        assert!(!folder(&dangling, &roots).repository);
    }

    #[test]
    fn recent_repositories_skip_projects_and_put_recent_work_first() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code");
        repository(&code.join("meridian"), "main");
        repository(&code.join("old"), "main");
        repository(&code.join("new"), "feat/sync");
        fs::create_dir_all(code.join("plain")).unwrap();
        fs::create_dir_all(code.join(".hidden/.git")).unwrap();
        let past = SystemTime::now() - Duration::from_secs(86_400);
        fs::File::options()
            .write(true)
            .open(code.join("old/.git/HEAD"))
            .unwrap()
            .set_modified(past)
            .unwrap();
        let roots = HashSet::from([code.join("meridian")]);

        let FolderListing::Recent { folders } = list("", Some(home.path()), &roots) else {
            panic!("expected recent folders");
        };
        assert_eq!(names(&folders), ["new", "old"]);
        assert_eq!(folders[0].branch.as_deref(), Some("feat/sync"));
        assert!(folders.iter().all(|folder| !folder.project));
    }

    #[cfg(unix)]
    #[test]
    fn every_path_to_a_folder_names_the_same_folder() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code");
        repository(&code.join("meridian"), "main");
        repository(&code.join("atlas"), "main");
        // `~/projects` is searched too, and here it leads to `~/Code`.
        std::os::unix::fs::symlink(&code, home.path().join("projects")).unwrap();
        let root = home.path().join("projects/meridian");
        let roots = HashSet::from([root.clone()]);
        let stored = root.to_string_lossy().into_owned();

        let FolderListing::Recent { folders } = list("", Some(home.path()), &roots) else {
            panic!("expected recent folders");
        };
        assert_eq!(names(&folders), ["atlas"], "each folder once, projects out");

        let FolderListing::Matches { exact, folders } =
            list("~/Code/meridian", Some(home.path()), &roots)
        else {
            panic!("expected matches");
        };
        let exact = exact.unwrap();
        assert!(exact.project, "another path to a project is the project");
        assert_eq!(exact.path, stored, "reported where the project stores it");
        assert!(folders.is_empty());

        let FolderListing::Matches { folders, .. } = list("~/Code/", Some(home.path()), &roots)
        else {
            panic!("expected matches");
        };
        assert_eq!(names(&folders), ["atlas", "meridian"]);
        assert!(!folders[0].project);
        assert!(folders[1].project);
        assert_eq!(folders[1].path, stored);

        // On a case-insensitive volume, the macOS default, `~/code` is `~/Code`.
        if home.path().join("cODE").is_dir() {
            let FolderListing::Matches { exact, .. } =
                list("~/code/MERIDIAN", Some(home.path()), &roots)
            else {
                panic!("expected matches");
            };
            let exact = exact.unwrap();
            assert!(exact.project);
            assert_eq!(exact.path, stored);
        }
    }

    #[test]
    fn recent_work_is_capped() {
        let home = tempfile::tempdir().unwrap();
        for index in 0..MAX_RECENT + 2 {
            repository(&home.path().join(format!("Code/r{index}")), "main");
        }
        let FolderListing::Recent { folders } = list("  ", Some(home.path()), &HashSet::new())
        else {
            panic!("expected recent folders");
        };
        assert_eq!(folders.len(), MAX_RECENT);
    }

    #[test]
    fn query_boundaries_and_unresolvable_paths_name_nothing() {
        let home = tempfile::tempdir().unwrap();
        let none = FolderListing::Missing { nearest: None };
        let roots = HashSet::new();
        let at_limit = format!("/{}", "a".repeat(MAX_QUERY_BYTES - 1));
        assert_eq!(list(&at_limit, Some(home.path()), &roots), none);
        let over = format!("/{}", "a".repeat(MAX_QUERY_BYTES));
        assert_eq!(list(&over, Some(home.path()), &roots), none);
        assert_eq!(list("/tmp/\0", Some(home.path()), &roots), none);
        assert_eq!(list("~someone/code", Some(home.path()), &roots), none);
        assert_eq!(list("code", None, &roots), none);

        // One byte under the limit is still read as a path.
        let folder = home.path().join("x");
        fs::create_dir_all(&folder).unwrap();
        let typed = format!("{}/", folder.display());
        assert!(typed.len() < MAX_QUERY_BYTES);
        assert!(matches!(
            list(&typed, Some(home.path()), &roots),
            FolderListing::Matches { exact: Some(_), .. }
        ));
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_directory_says_so() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let locked = home.path().join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads anything, so the check only holds for other users.
        let readable = fs::read_dir(&locked).is_ok();
        let listing = list("~/locked/a", Some(home.path()), &HashSet::new());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if !readable {
            assert_eq!(listing, FolderListing::Unreadable);
        }
    }

    #[test]
    fn edit_distance_stops_past_its_limit() {
        let chars = |text: &str| text.chars().collect::<Vec<_>>();
        assert_eq!(edit_distance(&chars("atlass"), &chars("atlas"), 2), Some(1));
        assert_eq!(edit_distance(&chars("atlsa"), &chars("atlas"), 2), Some(2));
        assert_eq!(edit_distance(&chars("zzzzz"), &chars("atlas"), 2), None);
        assert_eq!(edit_distance(&chars("a"), &chars("abcd"), 2), None);
    }
}
