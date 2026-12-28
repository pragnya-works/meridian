mod nested;
#[cfg(test)]
mod tests;

use super::{git, git_with, managed_branch, managed_path};
use meridian_core::ids::ThreadId;
use std::path::{Path, PathBuf};

const REPOSITORY: &str = "repository";
const NESTED: &str = "nested";
const FAILURE: &str = "error";
const ATTEMPTS: usize = 3;

pub struct Source {
    pub thread_id: ThreadId,
    pub folder: Option<PathBuf>,
}

pub fn pin(
    project: &Path,
    worktrees: &Path,
    source: &Source,
    fork: &ThreadId,
) -> Result<(), String> {
    let Some(repository) = repository_of(project) else {
        return Ok(());
    };
    start_record(&repository, worktrees, fork)?;
    if let Some(folder) = &source.folder {
        return record_folder(&repository, worktrees, folder, &source.thread_id, fork);
    }
    if copy_record(&repository, worktrees, &source.thread_id, fork)? {
        return Ok(());
    }
    if let Some(reason) = refusal(worktrees, &source.thread_id) {
        return Err(reason);
    }
    let own = managed_path(worktrees, &source.thread_id);
    let branch = format!("refs/heads/{}", managed_branch(&source.thread_id));
    if own.exists() || resolve(&repository, &branch).is_some() {
        record_folder(&repository, worktrees, &own, &source.thread_id, fork)
    } else {
        record(&repository, worktrees, fork)
    }
}

pub(super) fn pin_project(
    repository: &Path,
    worktrees: &Path,
    thread: &ThreadId,
) -> Result<(), String> {
    start_record(repository, worktrees, thread)?;
    record(repository, worktrees, thread)
}

pub fn refuse(worktrees: &Path, fork: &ThreadId, reason: &str) -> Result<(), String> {
    let store = store(worktrees, fork);
    std::fs::create_dir_all(&store)
        .and_then(|()| std::fs::write(store.join(FAILURE), reason))
        .map_err(|error| error.to_string())
}

pub(super) fn pinned(
    repository: &Path,
    worktrees: &Path,
    thread: &ThreadId,
) -> Result<Option<String>, String> {
    if let Some(reason) = refusal(worktrees, thread) {
        return Err(failed(&reason));
    }
    Ok(resolve(repository, &format!("{}^", reference(thread))))
}

pub(super) fn failed(reason: &str) -> String {
    format!("Couldn’t copy the files this thread was branched from: {reason}")
}

pub(super) fn finish(worktree: &Path, worktrees: &Path, thread: &ThreadId) -> Result<(), String> {
    let Some(recorded) = resolve(worktree, &reference(thread)) else {
        return Ok(());
    };
    let tree = |of: &str| resolve(worktree, &format!("{of}^{{tree}}"));
    if tree(&recorded) != tree("HEAD") {
        let source = format!("--source={recorded}");
        git(worktree, &["restore", &source, "--worktree", "--", ":/"])?;
    }
    nested::restore(&store(worktrees, thread).join(NESTED), worktree)
}

pub fn release(worktrees: &Path, thread: &ThreadId) -> Result<(), String> {
    let store = store(worktrees, thread);
    if let Ok(repository) = std::fs::read_to_string(store.join(REPOSITORY)) {
        let repository = Path::new(&repository);
        let reference = reference(thread);
        if repository.is_dir() && resolve(repository, &reference).is_some() {
            git(repository, &["update-ref", "-d", &reference])?;
        }
    }
    remove(&store)
}

fn start_record(repository: &Path, worktrees: &Path, thread: &ThreadId) -> Result<(), String> {
    let store = store(worktrees, thread);
    remove(&store)?;
    let path = repository
        .to_str()
        .ok_or("the repository path is not UTF-8")?;
    std::fs::create_dir_all(&store)
        .and_then(|()| std::fs::write(store.join(REPOSITORY), path))
        .map_err(|error| error.to_string())
}

fn record_folder(
    repository: &Path,
    worktrees: &Path,
    folder: &Path,
    source: &ThreadId,
    fork: &ThreadId,
) -> Result<(), String> {
    match same_repository(repository, folder) {
        Some(top) => record(&top, worktrees, fork),
        None => record_committed(repository, source, fork),
    }
}

fn record(top: &Path, worktrees: &Path, thread: &ThreadId) -> Result<(), String> {
    (1..ATTEMPTS).fold(read_files(top, worktrees, thread), |outcome, _| {
        outcome.or_else(|_| read_files(top, worktrees, thread))
    })
}

fn read_files(top: &Path, worktrees: &Path, thread: &ThreadId) -> Result<(), String> {
    if resolve(top, "HEAD").is_none() {
        return Ok(());
    }
    let index = git(
        top,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )?;
    let directory = tempfile::Builder::new()
        .prefix(".carry-")
        .tempdir_in(worktrees)
        .map_err(|error| error.to_string())?;
    let copy = directory.path().join("index");
    copy_index(Path::new(index.trim()), &copy).map_err(|error| error.to_string())?;
    let alone = [("GIT_INDEX_FILE", copy.as_os_str())];
    let spec = directory.path().join("paths");

    let replaced = nested::replaced(top, &alone)?;
    if !replaced.forgotten.is_empty() {
        write_pathspecs(&spec, &[], ":(literal)", &replaced.forgotten)?;
        let forget = [
            "rm",
            "--cached",
            "--force",
            "-r",
            "--quiet",
            "--ignore-unmatch",
        ];
        with_pathspecs(top, &forget, &spec, &alone)?;
    }

    let mut embedded = nested::untracked(top, &alone)?;
    write_pathspecs(&spec, &["."], ":(exclude,literal)", &embedded)?;
    let add = ["-c", "core.safecrlf=false", "add", "--all"];
    with_pathspecs(top, &add, &spec, &alone)?;
    let tree = git_with(top, &["write-tree"], &alone)?;
    commit(top, tree.trim(), "HEAD", thread)?;

    embedded.extend(replaced.repositories);
    embedded.sort();
    embedded.dedup();
    let kept = store(worktrees, thread).join(NESTED);
    remove(&kept)?;
    for path in embedded {
        nested::copy(&top.join(&path), &kept.join(&path))?;
    }
    Ok(())
}

fn write_pathspecs(
    file: &Path,
    plain: &[&str],
    magic: &str,
    paths: &[PathBuf],
) -> Result<(), String> {
    let mut listed = Vec::new();
    for entry in plain {
        listed.extend_from_slice(entry.as_bytes());
        listed.push(0);
    }
    for path in paths {
        listed.extend_from_slice(magic.as_bytes());
        listed.extend_from_slice(path.as_os_str().as_encoded_bytes());
        listed.push(0);
    }
    std::fs::write(file, listed).map_err(|error| error.to_string())
}

fn with_pathspecs(
    top: &Path,
    command: &[&str],
    spec: &Path,
    envs: &[(&str, &std::ffi::OsStr)],
) -> Result<(), String> {
    let spec = spec.to_str().ok_or("the worktree root is not UTF-8")?;
    let file = format!("--pathspec-from-file={spec}");
    let mut args = command.to_vec();
    args.extend([file.as_str(), "--pathspec-file-nul"]);
    git_with(top, &args, envs).map(drop)
}

fn record_committed(repository: &Path, source: &ThreadId, fork: &ThreadId) -> Result<(), String> {
    let branch = format!("refs/heads/{}", managed_branch(source));
    let tip = resolve(repository, &branch)
        .ok_or("the worktree of the original is gone and it committed nothing")?;
    let tree = format!("{tip}^{{tree}}");
    commit(repository, &tree, &tip, fork)
}

fn copy_record(
    repository: &Path,
    worktrees: &Path,
    source: &ThreadId,
    fork: &ThreadId,
) -> Result<bool, String> {
    let original = reference(source);
    let Some(commit) = resolve(repository, &original) else {
        return Ok(false);
    };
    git(repository, &["update-ref", &reference(fork), &commit])?;
    let kept = store(worktrees, fork).join(NESTED);
    nested::restore(&store(worktrees, source).join(NESTED), &kept)?;
    let whole = resolve(repository, &original).is_some();
    if !whole {
        remove(&kept)?;
    }
    Ok(whole)
}

fn commit(top: &Path, tree: &str, parent: &str, thread: &ThreadId) -> Result<(), String> {
    let names = ["AUTHOR", "COMMITTER"].map(|who| {
        let name = format!("GIT_{who}_NAME");
        let email = format!("GIT_{who}_EMAIL");
        [(name, "Meridian"), (email, "meridian@localhost")]
    });
    let identity = names
        .iter()
        .flatten()
        .map(|(key, value)| (key.as_str(), value.as_ref()))
        .collect::<Vec<_>>();
    let message = "Files a branched thread starts from";
    let args = ["commit-tree", tree, "-p", parent, "-m", message];
    let commit = git_with(top, &args, &identity)?;
    git(top, &["update-ref", &reference(thread), commit.trim()]).map(drop)
}

fn copy_index(index: &Path, copy: &Path) -> std::io::Result<()> {
    let written = match std::fs::metadata(index) {
        Ok(metadata) => metadata.modified()?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    std::fs::copy(index, copy)?;
    let file = std::fs::File::options().write(true).open(copy)?;
    file.set_modified(written)
}

fn repository_of(project: &Path) -> Option<PathBuf> {
    let top = git(project, &["rev-parse", "--show-toplevel"]).ok()?;
    Some(without_newline(&top))
}

fn without_newline(printed: &str) -> PathBuf {
    PathBuf::from(printed.strip_suffix('\n').unwrap_or(printed))
}

fn same_repository(repository: &Path, folder: &Path) -> Option<PathBuf> {
    let common = |path: &Path| {
        let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let found = git(path, &args).ok()?;
        std::fs::canonicalize(without_newline(&found)).ok()
    };
    let top = repository_of(folder)?;
    (common(repository)? == common(folder)?).then_some(top)
}

fn resolve(repository: &Path, revision: &str) -> Option<String> {
    let args = ["rev-parse", "--verify", "--quiet", revision];
    let found = git(repository, &args).ok()?;
    Some(found.trim().to_owned())
}

fn refusal(worktrees: &Path, thread: &ThreadId) -> Option<String> {
    std::fs::read_to_string(store(worktrees, thread).join(FAILURE)).ok()
}

fn remove(store: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(store) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}

fn store(worktrees: &Path, thread: &ThreadId) -> PathBuf {
    worktrees.join(format!("{thread}.carry"))
}

fn reference(thread: &ThreadId) -> String {
    format!("refs/meridian/carry/{thread}")
}
