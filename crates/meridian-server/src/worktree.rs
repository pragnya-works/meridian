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
        let output = tokio::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .kill_on_drop(true)
            .output()
            .await
            .ok()?;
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
    let path = worktree_root.join(thread_id.to_string());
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

fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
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
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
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
}
