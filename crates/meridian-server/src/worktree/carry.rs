mod database;
mod files;
mod nested;
mod snapshot;
#[cfg(test)]
mod tests;
mod within;

use super::{git, git_with, managed_branch, managed_path};
use files::{folder_over, private_folder, restore};
use meridian_core::ids::ThreadId;
use snapshot::Snapshot;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use within::Within;

const REPOSITORY: &str = "repository";
const OBJECTS: &str = "objects";
const SNAPSHOT: &str = "snapshot";
const NESTED: &str = "nested";
const FAILURE: &str = "error";
const SUFFIX: &str = ".carry";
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
    if let Some(reason) = refusal(worktrees, &source.thread_id) {
        return Err(reason);
    }
    if copy_record(&repository, worktrees, &source.thread_id, fork)? {
        return Ok(());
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
    private_folder(&store)
        .and_then(|()| std::fs::write(store.join(FAILURE), reason))
        .map_err(|error| error.to_string())
}

pub(super) fn pinned(worktrees: &Path, thread: &ThreadId) -> Result<Option<String>, String> {
    if let Some(reason) = refusal(worktrees, thread) {
        return Err(failed(&reason));
    }
    Ok(Snapshot::of(&store(worktrees, thread)).map(|snapshot| snapshot.base))
}

pub(super) fn failed(reason: &str) -> String {
    format!("Couldn’t copy the files this thread was branched from: {reason}")
}

pub(super) fn finish(worktree: &Path, worktrees: &Path, thread: &ThreadId) -> Result<(), String> {
    let store = store(worktrees, thread);
    let Some(snapshot) = Snapshot::of(&store) else {
        return Ok(());
    };
    let objects = store.join(OBJECTS);
    let kept_apart = [("GIT_OBJECT_DIRECTORY", objects.as_os_str())];
    let tree = |of: &str| {
        let args = ["rev-parse", "--verify", &format!("{of}^{{tree}}")];
        git_with(worktree, &args, &kept_apart)
    };
    if tree(&snapshot.commit)? != tree("HEAD")? {
        let source = format!("--source={}", snapshot.commit);
        let args = ["restore", &source, "--worktree", "--", ":/"];
        git_with(worktree, &args, &kept_apart)?;
    }
    restore(&store.join(NESTED), worktree)
}

pub fn release(worktrees: &Path, thread: &ThreadId) -> Result<(), String> {
    let store = store(worktrees, thread);
    match std::fs::remove_file(store.join(SNAPSHOT)) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.to_string()),
        _ => {}
    }
    match std::fs::read_to_string(store.join(REPOSITORY)) {
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        repository => {
            let repository = repository.map_err(|error| error.to_string())?;
            let_go(Path::new(&repository), &reference(thread))?;
        }
    }
    remove(&store)
}

fn let_go(repository: &Path, reference: &str) -> Result<(), String> {
    let is_held = || repository.is_dir() && resolve(repository, reference).is_some();
    if !is_held() {
        return Ok(());
    }
    match git(repository, &["update-ref", "-d", reference]) {
        Err(error) if is_held() => Err(error),
        _ => Ok(()),
    }
}

pub fn kept(worktrees: &Path) -> Vec<ThreadId> {
    let Ok(entries) = std::fs::read_dir(worktrees) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let name = entry.ok()?.file_name();
            ThreadId::parse(name.to_str()?.strip_suffix(SUFFIX)?).ok()
        })
        .collect()
}

fn start_record(repository: &Path, worktrees: &Path, thread: &ThreadId) -> Result<(), String> {
    let store = store(worktrees, thread);
    remove(&store)?;
    let path = repository
        .to_str()
        .ok_or("the repository path is not UTF-8")?;
    let shared = git_path(repository, "objects")?;
    let quoted = shared.replace('\\', "\\\\").replace('"', "\\\"");
    let info = store.join(OBJECTS).join("info");
    private_folder(&store)
        .and_then(|()| std::fs::create_dir_all(&info))
        .and_then(|()| std::fs::write(info.join("alternates"), format!("\"{quoted}\"\n")))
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
        None => record_committed(repository, worktrees, source, fork),
    }
}

fn record(top: &Path, worktrees: &Path, thread: &ThreadId) -> Result<(), String> {
    (1..ATTEMPTS).fold(read_files(top, worktrees, thread), |outcome, _| {
        outcome.or_else(|_| read_files(top, worktrees, thread))
    })
}

fn read_files(top: &Path, worktrees: &Path, thread: &ThreadId) -> Result<(), String> {
    let Some(base) = resolve(top, "HEAD") else {
        return Ok(());
    };
    let store = store(worktrees, thread);
    let directory = tempfile::tempdir_in(&store).map_err(|error| error.to_string())?;
    let copy = directory.path().join("index");
    let index = git_path(top, "index")?;
    copy_index(Path::new(&index), &copy).map_err(|error| error.to_string())?;
    let objects = store.join(OBJECTS);
    let alone = [
        ("GIT_INDEX_FILE", copy.as_os_str()),
        ("GIT_OBJECT_DIRECTORY", objects.as_os_str()),
    ];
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
    let snapshot = Snapshot::record(top, tree.trim(), base, &objects)?;

    embedded.extend(replaced.repositories);
    embedded.sort();
    embedded.dedup();
    let kept = store.join(NESTED);
    remove(&kept)?;
    for path in embedded {
        nested::copy(&top.join(&path), &kept.join(&path))?;
    }
    snapshot.publish(top, &store, thread)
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

fn record_committed(
    repository: &Path,
    worktrees: &Path,
    source: &ThreadId,
    fork: &ThreadId,
) -> Result<(), String> {
    let branch = format!("refs/heads/{}", managed_branch(source));
    let tip = resolve(repository, &branch)
        .ok_or("the worktree of the original is gone and it committed nothing")?;
    let (base, commit) = (tip.clone(), tip);
    Snapshot { base, commit }.publish(repository, &store(worktrees, fork), fork)
}

fn copy_record(
    repository: &Path,
    worktrees: &Path,
    source: &ThreadId,
    fork: &ThreadId,
) -> Result<bool, String> {
    let (from, to) = (store(worktrees, source), store(worktrees, fork));
    let Some(snapshot) = Snapshot::of(&from) else {
        return Ok(false);
    };
    let copied = folder_over(&from.join(OBJECTS), &to.join(OBJECTS), Within::Objects)
        .and_then(|()| restore(&from.join(NESTED), &to.join(NESTED)));
    if Snapshot::of(&from).as_ref() != Some(&snapshot) {
        start_record(repository, worktrees, fork)?;
        return Ok(false);
    }
    copied?;
    snapshot.publish(repository, &to, fork)?;
    Ok(true)
}

fn copy_index(index: &Path, copy: &Path) -> std::io::Result<()> {
    let written = match std::fs::metadata(index) {
        Ok(metadata) => metadata.modified()?,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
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

fn git_path(repository: &Path, name: &str) -> Result<String, String> {
    let args = ["rev-parse", "--path-format=absolute", "--git-path", name];
    let path = git(repository, &args)?;
    Ok(path.strip_suffix('\n').unwrap_or(&path).to_owned())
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
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}

fn store(worktrees: &Path, thread: &ThreadId) -> PathBuf {
    worktrees.join(format!("{thread}{SUFFIX}"))
}

fn reference(thread: &ThreadId) -> String {
    format!("refs/meridian/carry/{thread}")
}
