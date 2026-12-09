//! Managed Git worktrees for isolated agent threads.

use meridian_core::ids::ThreadId;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct PreparedWorktree {
    pub branch: String,
    pub path: PathBuf,
}

pub(crate) async fn current_branch(cwd: &str) -> Option<String> {
    async fn read_git(cwd: &str, args: &[&str]) -> Option<String> {
        let mut command = tokio::process::Command::new("git");
        command.args(args).current_dir(cwd).kill_on_drop(true);
        for key in crate::git::SCRUBBED_ENV {
            command.env_remove(key);
        }
        let output = command.output().await.ok()?;
        if !output.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let branch = read_git(cwd, &["branch", "--show-current"]).await?;
        if branch.is_empty() {
            let head = read_git(cwd, &["rev-parse", "--short", "HEAD"]).await?;
            Some(format!("detached @ {head}"))
        } else {
            Some(branch)
        }
    })
    .await
    .ok()
    .flatten()
}

/// Creates or reuses the deterministic worktree belonging to one Meridian
/// thread. The worktree is kept inside Meridian's data directory and uses a
/// thread-specific branch rooted at the project's current HEAD.
pub fn prepare(
    workspace_root: &str,
    thread_id: &ThreadId,
    worktree_root: &Path,
) -> Result<PreparedWorktree, String> {
    let root_output = git(Path::new(workspace_root), &["rev-parse", "--show-toplevel"])?;
    let repo_root = PathBuf::from(root_output.trim());
    std::fs::create_dir_all(worktree_root)
        .map_err(|error| format!("failed to create worktree root: {error}"))?;
    let _ = git(&repo_root, &["worktree", "prune"]);

    let branch = format!("meridian/{thread_id}");
    let path = managed_path(worktree_root, thread_id);
    if path.exists() {
        if git(&path, &["rev-parse", "--is-inside-work-tree"]).is_ok() {
            let current = git(&path, &["branch", "--show-current"])?;
            if current.trim() == branch {
                return Ok(PreparedWorktree { branch, path });
            }
            return Err(format!(
                "managed worktree {} is on branch {}, expected {branch}",
                path.display(),
                current.trim()
            ));
        }
        if std::fs::read_dir(&path)
            .map_err(|error| format!("failed to inspect {}: {error}", path.display()))?
            .next()
            .is_some()
        {
            return Err(format!(
                "managed worktree path {} exists but is not a valid git worktree",
                path.display()
            ));
        }
    }

    let branch_ref = format!("refs/heads/{branch}");
    let branch_exists = git(&repo_root, &["show-ref", "--verify", &branch_ref]).is_ok();
    let args = if branch_exists {
        vec!["worktree", "add", path.to_str().unwrap_or(""), &branch]
    } else {
        vec![
            "worktree",
            "add",
            "-b",
            &branch,
            path.to_str().unwrap_or(""),
            "HEAD",
        ]
    };
    git(&repo_root, &args)?;
    Ok(PreparedWorktree { branch, path })
}

/// Where Meridian keeps a thread's worktree. Only this path is ever removed;
/// a worktree the client named is the user's checkout and stays.
pub(crate) fn managed_path(worktree_root: &Path, thread_id: &ThreadId) -> PathBuf {
    worktree_root.join(thread_id.as_str())
}

/// Whether removing the worktree would lose work: uncommitted or untracked
/// files, or a checkout Git cannot read. A missing worktree has nothing to lose.
pub(crate) fn has_unsaved_work(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Ok(info) if info.is_dir() => {
            !git(path, &["status", "--porcelain", "--ignore-submodules=none"])
                .is_ok_and(|status| status.trim().is_empty())
        }
        _ => true,
    }
}

/// Removes a managed worktree and its Git registration. The thread's branch
/// stays in the repository, so committed work is never lost.
pub(crate) fn remove(path: &Path) -> Result<(), String> {
    let info = match std::fs::symlink_metadata(path) {
        Ok(info) => info,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("failed to inspect {}: {error}", path.display())),
    };
    if !info.is_dir() {
        return Err(format!("{} is not a worktree directory", path.display()));
    }
    let common_dir = git(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()
    .map(|dir| PathBuf::from(dir.trim()));
    let path_arg = path.to_string_lossy();
    if let Some(common_dir) = &common_dir
        && git_in(
            common_dir,
            &["worktree", "remove", "--force", "--force", &path_arg],
        )
        .is_ok()
    {
        return Ok(());
    }
    // The repository moved or the registration is broken: delete the files
    // and let Git drop the stale registration.
    std::fs::remove_dir_all(path)
        .map_err(|error| format!("failed to remove {}: {error}", path.display()))?;
    if let Some(common_dir) = &common_dir {
        let _ = git_in(common_dir, &["worktree", "prune"]);
    }
    Ok(())
}

fn git_in(git_dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut full = vec![
        "--git-dir",
        git_dir.to_str().ok_or("git directory is not UTF-8")?,
    ];
    full.extend_from_slice(args);
    git(git_dir, &full)
}

fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("git");
    command.args(args).current_dir(cwd);
    for key in crate::git::SCRUBBED_ENV {
        command.env_remove(key);
    }
    let output = command
        .output()
        .map_err(|error| format!("failed to run git {}: {error}", args.join(" ")))?;
    if output.status.success() {
        String::from_utf8(output.stdout)
            .map_err(|error| format!("git output was not UTF-8: {error}"))
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if stderr.is_empty() {
            Err(format!("git {} failed", args.join(" ")))
        } else {
            Err(stderr)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_ok(cwd: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        command.args(args).current_dir(cwd);
        for key in crate::git::SCRUBBED_ENV {
            command.env_remove(key);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    #[tokio::test]
    async fn prepares_and_reuses_a_thread_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git_ok(&repo, &["init", "-q"]);
        git_ok(&repo, &["config", "user.email", "test@example.com"]);
        git_ok(&repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("file.txt"), "base").unwrap();
        git_ok(&repo, &["add", "file.txt"]);
        git_ok(&repo, &["commit", "-qm", "base"]);

        let id = ThreadId::new();
        let roots = temp.path().join("worktrees");
        let first = prepare(repo.to_str().unwrap(), &id, &roots).unwrap();
        assert_eq!(first.branch, format!("meridian/{id}"));
        assert_eq!(
            std::fs::read_to_string(first.path.join("file.txt")).unwrap(),
            "base"
        );
        std::fs::write(first.path.join("agent.txt"), "isolated").unwrap();
        assert!(!repo.join("agent.txt").exists());

        let second = prepare(repo.to_str().unwrap(), &id, &roots).unwrap();
        assert_eq!(second.path, first.path);
        assert!(second.path.join("agent.txt").exists());

        let cwd = second.path.to_str().unwrap();
        assert_eq!(current_branch(cwd).await, Some(second.branch));
        git_ok(&second.path, &["switch", "--detach"]);
        let head = git_ok(&second.path, &["rev-parse", "--short", "HEAD"]);
        assert_eq!(
            current_branch(cwd).await,
            Some(format!("detached @ {}", head.trim()))
        );
        assert_eq!(current_branch(temp.path().to_str().unwrap()).await, None);
    }

    #[test]
    fn removal_keeps_the_branch_and_survives_a_moved_repository() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git_ok(&repo, &["init", "-q"]);
        git_ok(&repo, &["config", "user.email", "test@example.com"]);
        git_ok(&repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("file.txt"), "base").unwrap();
        git_ok(&repo, &["add", "file.txt"]);
        git_ok(&repo, &["commit", "-qm", "base"]);
        let roots = temp.path().join("worktrees");

        let missing = managed_path(&roots, &ThreadId::new());
        assert!(!has_unsaved_work(&missing));
        remove(&missing).unwrap();

        let clean = prepare(repo.to_str().unwrap(), &ThreadId::new(), &roots).unwrap();
        assert!(!has_unsaved_work(&clean.path));
        std::fs::write(clean.path.join("untracked.txt"), "new").unwrap();
        assert!(has_unsaved_work(&clean.path));
        remove(&clean.path).unwrap();
        assert!(!clean.path.exists());
        assert!(git_ok(&repo, &["branch", "--list", &clean.branch]).contains(&clean.branch));

        // A repository moved away leaves a checkout Git cannot resolve.
        let stranded = prepare(repo.to_str().unwrap(), &ThreadId::new(), &roots).unwrap();
        std::fs::rename(&repo, temp.path().join("moved")).unwrap();
        assert!(
            has_unsaved_work(&stranded.path),
            "unreadable checkouts count as unsaved"
        );
        remove(&stranded.path).unwrap();
        assert!(!stranded.path.exists());
    }
}
