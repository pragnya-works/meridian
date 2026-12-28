#[cfg(test)]
mod tests;

use super::{git, git_with, managed_branch};
use meridian_core::ids::ThreadId;
use std::path::{Path, PathBuf};

pub struct Origin {
    pub thread_id: ThreadId,
    pub folder: Option<PathBuf>,
}

pub(super) struct Start {
    pub commit: String,
    pub unsaved: bool,
}

pub(super) fn start_from(
    repo_root: &Path,
    origin: &Origin,
    thread_id: &ThreadId,
    scratch: &Path,
) -> Result<Option<Start>, String> {
    if let Some(folder) = &origin.folder
        && let Some(top) = same_repository(repo_root, folder)
    {
        return record(&top, thread_id, scratch).map(Some).map_err(|error| {
            format!("Couldn’t copy the files this thread was branched from: {error}")
        });
    }
    let branch = format!("refs/heads/{}", managed_branch(&origin.thread_id));
    let kept = git(repo_root, &["rev-parse", "--verify", "--quiet", &branch]);
    Ok(kept.ok().map(|commit| Start {
        commit: commit.trim().to_owned(),
        unsaved: false,
    }))
}

pub(super) fn finish(worktree: &Path, thread_id: &ThreadId) -> Result<(), String> {
    let reference = reference(thread_id);
    let recorded = git(worktree, &["rev-parse", "--verify", "--quiet", &reference]);
    let Ok(recorded) = recorded else {
        return Ok(());
    };
    let source = format!("--source={}", recorded.trim());
    git(worktree, &["restore", &source, "--worktree", "--", ":/"])?;
    git(worktree, &["update-ref", "-d", &reference]).map(drop)
}

fn record(top: &Path, thread_id: &ThreadId, scratch: &Path) -> Result<Start, String> {
    let head = git(top, &["rev-parse", "HEAD"])?.trim().to_owned();
    let index = git(
        top,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )?;
    let directory = tempfile::Builder::new()
        .prefix(".carry-")
        .tempdir_in(scratch)
        .map_err(|error| error.to_string())?;
    let copy = directory.path().join("index");
    match std::fs::copy(index.trim(), &copy) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.to_string()),
        _ => {}
    }
    let alone = [("GIT_INDEX_FILE", copy.as_os_str())];
    git_with(top, &["add", "--all"], &alone)?;
    let tree = git_with(top, &["write-tree"], &alone)?;
    let unchanged = git(top, &["rev-parse", "HEAD^{tree}"])?;
    let unsaved = tree != unchanged;
    if unsaved {
        let author = ["GIT_AUTHOR", "GIT_COMMITTER"].map(|who| {
            let (name, email) = (format!("{who}_NAME"), format!("{who}_EMAIL"));
            (name, email)
        });
        let identity = author
            .iter()
            .flat_map(|(name, email)| [(name, "Meridian"), (email, "meridian@localhost")])
            .map(|(key, value)| (key.as_str(), value.as_ref()))
            .collect::<Vec<_>>();
        let message = "Files a branched thread starts from";
        let commit = ["commit-tree", tree.trim(), "-p", &head, "-m", message];
        let commit = git_with(top, &commit, &identity)?;
        git(top, &["update-ref", &reference(thread_id), commit.trim()])?;
    }
    Ok(Start {
        commit: head,
        unsaved,
    })
}

fn same_repository(repo_root: &Path, folder: &Path) -> Option<PathBuf> {
    let common = |path: &Path| {
        let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let found = git(path, &args).ok()?;
        std::fs::canonicalize(found.trim()).ok()
    };
    let top = git(folder, &["rev-parse", "--show-toplevel"]).ok()?;
    (common(repo_root)? == common(folder)?).then(|| PathBuf::from(top.trim()))
}

fn reference(thread_id: &ThreadId) -> String {
    format!("refs/meridian/carry/{thread_id}")
}
