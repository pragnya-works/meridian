//! Staging a workspace into a snapshot's index: the Git plumbing one shadow
//! repository and one workspace share, and the rules for what a snapshot
//! takes in.

use std::path::PathBuf;
use std::process::Command;

/// How much one snapshot takes in.
#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    /// Larger files are recorded by size and modification time instead of
    /// content, so one rendered video cannot grow the snapshot store by its
    /// size every turn. Matches the inspector's image preview limit.
    pub file_bytes: u64,
    /// A folder with more new or changed files than this is refused instead
    /// of hashed: it is almost certainly not a project, such as a home
    /// folder.
    pub changes: usize,
    /// The part of a turn's patch kept in the event log. Every file and its
    /// line counts are kept regardless; past this, files show without lines.
    pub diff_bytes: usize,
}

pub(super) const LIMITS: Limits = Limits {
    file_bytes: 10 * 1024 * 1024,
    changes: 250_000,
    diff_bytes: 256 * 1024,
};
/// Dependency and build folders left out of a folder that is not itself a
/// Git repository, since no `.gitignore` there says so. Nested repositories
/// are not searched for inside them either.
pub(super) const UNTRACKED_FOLDERS: [&str; 7] = [
    "target",
    "node_modules",
    ".next",
    "dist",
    "build",
    ".cache",
    ".venv",
];

pub(super) struct Base {
    pub repo: PathBuf,
    pub workspace: PathBuf,
    /// The staging index for this workspace. It persists between captures,
    /// so Git rehashes only files whose size or time changed.
    pub index: PathBuf,
}

impl Base {
    /// Stages the workspace: every file Git would track, without nested
    /// repositories (each has its own snapshot) and with large files as a
    /// stand-in. `untracked_folders` leaves dependency and build folders out
    /// of a workspace that is not a repository.
    pub(super) fn stage(
        &self,
        nested: &[String],
        untracked_folders: bool,
        limits: Limits,
    ) -> Result<(), String> {
        self.forget(nested)?;
        let (changed, large) = self.changes(untracked_folders, limits)?;
        // Nothing new, changed or deleted: the index already is the tree.
        if changed == 0 && nested.is_empty() {
            return Ok(());
        }
        if changed > limits.changes {
            return Err(format!(
                "{} has {changed} new or changed files, more than the {} a snapshot takes. Point the project at the folder you work in.",
                self.workspace.display(),
                limits.changes
            ));
        }
        self.add_all(nested, &large, untracked_folders)?;
        for (path, metadata) in &large {
            self.stand_in(path, metadata, limits)?;
        }
        Ok(())
    }

    /// Drops the index entries of folders that became repositories: they
    /// leave this snapshot for their own.
    fn forget(&self, nested: &[String]) -> Result<(), String> {
        if nested.is_empty() {
            return Ok(());
        }
        let literal = nested
            .iter()
            .map(|path| format!(":(literal){path}"))
            .collect::<Vec<_>>();
        let mut remove = vec![
            "rm",
            "-r",
            "--cached",
            "-q",
            "--ignore-unmatch",
            "--force",
            "--",
        ];
        remove.extend(literal.iter().map(String::as_str));
        self.git(&remove, true)
    }

    /// How many files are new, changed or deleted since the last snapshot,
    /// and which of them are over the size limit.
    fn changes(
        &self,
        untracked_folders: bool,
        limits: Limits,
    ) -> Result<(usize, Vec<(String, std::fs::Metadata)>), String> {
        let mut list = vec![
            "ls-files",
            "-z",
            "--others",
            "--modified",
            "--exclude-standard",
        ];
        let excludes = UNTRACKED_FOLDERS.map(|name| format!("--exclude={name}/"));
        if untracked_folders {
            list.extend(excludes.iter().map(String::as_str));
        }
        let listed = self.git_stdout(&list, true)?;
        let mut changed = 0;
        let mut large = Vec::new();
        // Nested repositories are listed as folders: `path/`.
        for path in listed
            .split('\0')
            .filter(|path| !path.is_empty() && !path.ends_with('/'))
        {
            changed += 1;
            if let Ok(metadata) = std::fs::symlink_metadata(self.workspace.join(path))
                && metadata.is_file()
                && metadata.len() > limits.file_bytes
            {
                large.push((path.to_owned(), metadata));
            }
        }
        Ok((changed, large))
    }

    /// `git add -A` of everything but nested repositories, large files and,
    /// outside a repository, dependency and build folders.
    fn add_all(
        &self,
        nested: &[String],
        large: &[(String, std::fs::Metadata)],
        untracked_folders: bool,
    ) -> Result<(), String> {
        // Git refuses to exclude what `.gitignore` already leaves out.
        let ignored = self.ignored(nested)?;
        let mut pathspecs = b".\0".to_vec();
        let mut exclude = |kind: &str, path: &str| {
            pathspecs.extend_from_slice(format!(":(exclude,{kind}){path}\0").as_bytes());
        };
        let kept = nested
            .iter()
            .filter(|path| !ignored.contains(&path.as_str()));
        for path in kept.chain(large.iter().map(|(path, _)| path)) {
            exclude("literal", path);
        }
        if untracked_folders {
            for name in UNTRACKED_FOLDERS {
                exclude("glob", &format!("**/{name}/**"));
            }
        }
        // From a file, not arguments: the list has no length limit.
        let scratch = self.index.with_extension("pathspecs");
        std::fs::write(&scratch, &pathspecs).map_err(|e| e.to_string())?;
        let from_file = format!("--pathspec-from-file={}", scratch.display());
        let added = self.git(&["add", "-A", &from_file, "--pathspec-file-nul"], true);
        let _ = std::fs::remove_file(&scratch);
        added
    }

    /// Stages a stand-in for a file over the size limit: its size and time.
    fn stand_in(
        &self,
        path: &str,
        metadata: &std::fs::Metadata,
        limits: Limits,
    ) -> Result<(), String> {
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |time| time.as_nanos());
        let stand_in = format!(
            "Over {} bytes: recorded by size and time, not content.\nSize: {} bytes\nModified: {modified}\n",
            limits.file_bytes,
            metadata.len()
        );
        let scratch = self.index.with_extension("stand-in");
        std::fs::write(&scratch, stand_in).map_err(|e| e.to_string())?;
        let blob = self.git_stdout(
            &["hash-object", "-w", "--", &scratch.to_string_lossy()],
            false,
        );
        let _ = std::fs::remove_file(&scratch);
        let mode = if is_executable(metadata) {
            "100755"
        } else {
            "100644"
        };
        let entry = format!("{mode},{},{path}", blob?);
        self.git(&["update-index", "--add", "--cacheinfo", &entry], true)
    }
    /// The nested repositories this workspace's ignore rules leave out:
    /// `check-ignore` exits 0 for an ignored path and 1 for any other.
    fn ignored<'a>(&self, nested: &'a [String]) -> Result<Vec<&'a str>, String> {
        let mut ignored = Vec::new();
        for path in nested {
            let status = self
                .command(&["check-ignore", "-q", "--", path], true)
                .output()
                .map_err(|e| format!("failed to run git: {e}"))?
                .status;
            match status.code() {
                Some(0) => ignored.push(path.as_str()),
                Some(1) => {}
                _ => return Err(format!("git check-ignore failed for {path}: {status}")),
            }
        }
        Ok(ignored)
    }

    pub(super) fn command(&self, args: &[&str], with_index: bool) -> Command {
        let mut command = Command::new("git");
        command
            // Pathspecs read from stdin resolve against the working directory.
            .current_dir(&self.workspace)
            .arg("--git-dir")
            .arg(&self.repo)
            .arg("--work-tree")
            .arg(&self.workspace)
            // Unusual file names stay readable in patches.
            .args(["-c", "core.quotePath=false"])
            .args(args)
            // Variables inherited from the host shell would break the
            // exclude rules or redirect the repository. The GIT_INDEX_FILE
            // for the staging pass is set afterwards and still wins.
            .env("GIT_AUTHOR_NAME", "Meridian")
            .env("GIT_AUTHOR_EMAIL", "meridian@localhost")
            .env("GIT_COMMITTER_NAME", "Meridian")
            .env("GIT_COMMITTER_EMAIL", "meridian@localhost");
        for key in crate::git::SCRUBBED_ENV {
            command.env_remove(key);
        }
        if with_index {
            command.env("GIT_INDEX_FILE", &self.index);
        }
        command
    }

    pub(super) fn git(&self, args: &[&str], with_index: bool) -> Result<(), String> {
        let output = self
            .command(args, with_index)
            .output()
            .map_err(|e| format!("failed to run git: {e}"))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }

    pub(super) fn git_stdout(&self, args: &[&str], with_index: bool) -> Result<String, String> {
        let output = self
            .command(args, with_index)
            .output()
            .map_err(|e| format!("failed to run git: {e}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            Err(format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }

    pub(super) fn git_optional_stdout(
        &self,
        args: &[&str],
        with_index: bool,
    ) -> Result<Option<String>, String> {
        let output = self
            .command(args, with_index)
            .output()
            .map_err(|e| format!("failed to run git: {e}"))?;
        if output.status.success() {
            Ok(Some(
                String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            ))
        } else {
            Ok(None)
        }
    }
}

#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &std::fs::Metadata) -> bool {
    false
}
