mod patch;
mod paths;
mod stand_ins;

use super::elsewhere::owner_git;
pub(super) use patch::fit_patch;
use patch::{MAX_PATCH_READ, Patch};
use paths::path_bytes;
pub(super) use paths::{is_file_at, path_from_bytes, records};
use stand_ins::StandIn;
pub(super) use stand_ins::{is_stand_in, stand_in_text};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    pub file_bytes: u64,
    pub changes: usize,
    pub diff_bytes: usize,
    pub stored_bytes: u64,
}

pub(super) const LIMITS: Limits = Limits {
    file_bytes: 10 * 1024 * 1024,
    changes: 250_000,
    diff_bytes: 256 * 1024,
    stored_bytes: 5 * 1024 * 1024 * 1024,
};
pub(super) const UNTRACKED_FOLDERS: [&str; 7] = [
    "target",
    "node_modules",
    ".next",
    "dist",
    "build",
    ".cache",
    ".venv",
];

const ATTRIBUTES: &str = "* -text -ident -filter !working-tree-encoding\n";

#[derive(Debug)]
pub(super) enum Unstaged {
    Refused(String),
    Git(String),
}

impl From<String> for Unstaged {
    fn from(error: String) -> Self {
        Self::Git(error)
    }
}

impl From<Unstaged> for String {
    fn from(error: Unstaged) -> Self {
        match error {
            Unstaged::Refused(error) | Unstaged::Git(error) => error,
        }
    }
}

pub(super) struct Base {
    pub repo: PathBuf,
    pub workspace: PathBuf,
    pub index: PathBuf,
    pub objects: Option<PathBuf>,
}

impl Base {
    pub(super) fn bare(repo: &Path) -> Self {
        Self {
            workspace: repo.to_owned(),
            index: repo.join("index"),
            repo: repo.to_owned(),
            objects: None,
        }
    }

    pub(super) fn isolate(&self) -> Result<(), String> {
        let info = self.repo.join("info");
        std::fs::create_dir_all(&info)
            .and_then(|()| std::fs::write(info.join("attributes"), ATTRIBUTES))
            .and_then(|()| std::fs::write(info.join("exclude"), self.ignored_by_owner()))
            .map_err(|e| format!("cannot prepare the snapshot repository: {e}"))
    }

    fn ignored_by_owner(&self) -> Vec<u8> {
        let mut command = Command::new("git");
        command
            .current_dir(&self.workspace)
            .args(["-c", "core.fsmonitor=false", "ls-files", "-z"])
            .args(["--others", "--ignored", "--exclude-standard", "--directory"]);
        for key in crate::git::SCRUBBED_ENV {
            command.env_remove(key);
        }
        let Some(output) = command.output().ok().filter(|o| o.status.success()) else {
            return Vec::new();
        };
        let mut paths = records(&output.stdout).collect::<Vec<_>>();
        if paths.contains(&b"./".as_slice()) {
            if owner_git(&self.workspace, &["check-ignore", "-q", "--", "."]).is_some() {
                return Vec::new();
            }
            paths.retain(|path| *path != b"./");
        }
        let mut patterns = Vec::new();
        for path in paths {
            patterns.push(b'/');
            for byte in path {
                if matches!(byte, b'\n' | b'\r') {
                    patterns.push(b'?');
                    continue;
                }
                if b"\\*?[ ".contains(byte) {
                    patterns.push(b'\\');
                }
                patterns.push(*byte);
            }
            patterns.push(b'\n');
        }
        patterns
    }

    pub(super) fn discard_index(&self) {
        let _ = std::fs::remove_file(&self.index);
        let mut lock = self.index.clone().into_os_string();
        lock.push(".lock");
        let _ = std::fs::remove_file(lock);
    }

    pub(super) fn stage(
        &self,
        nested: &[PathBuf],
        untracked_folders: bool,
        limits: Limits,
    ) -> Result<(), Unstaged> {
        self.forget(nested)?;
        self.forget_ignored(untracked_folders)?;
        let (changed, stand_ins) = self.changes(untracked_folders, limits)?;
        if changed == 0 && nested.is_empty() {
            return Ok(());
        }
        if changed > limits.changes {
            return Err(Unstaged::Refused(format!(
                "{} has {changed} new or changed files, more than the {} a snapshot takes. Point the project at the folder you work in.",
                self.workspace.display(),
                limits.changes
            )));
        }
        self.add_all(nested, &stand_ins, untracked_folders)?;
        self.add_stand_ins(&stand_ins)?;
        Ok(())
    }

    fn forget(&self, nested: &[PathBuf]) -> Result<(), String> {
        if nested.is_empty() {
            return Ok(());
        }
        let mut pathspecs = Vec::new();
        for path in nested {
            pathspecs.extend_from_slice(b":(literal)");
            pathspecs.extend_from_slice(&path_bytes(path));
            pathspecs.push(0);
        }
        self.git_with_pathspecs(
            &["rm", "-r", "--cached", "-q", "--ignore-unmatch", "--force"],
            &pathspecs,
        )
    }

    fn forget_ignored(&self, untracked_folders: bool) -> Result<(), String> {
        let listed = self.list(&["--cached", "--ignored"], untracked_folders)?;
        if listed.is_empty() {
            return Ok(());
        }
        self.remove_entries(&listed)
    }

    pub(super) fn remove_entries(&self, paths: &[u8]) -> Result<(), String> {
        self.git_bytes(
            &["update-index", "--force-remove", "-z", "--stdin"],
            Some(paths),
            true,
        )
        .map(drop)
    }

    pub(super) fn tree_without_ignored(
        &self,
        commit: &str,
        tree: &str,
        untracked_folders: bool,
    ) -> Result<String, String> {
        let gone = [
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
            "--diff-filter=D",
            commit,
            tree,
        ];
        if self.git_bytes(&gone, None, false)?.is_empty() {
            return Ok(commit.to_owned());
        }
        let scratch = Self {
            repo: self.repo.clone(),
            workspace: self.workspace.clone(),
            index: self.index.with_extension("before"),
            objects: None,
        };
        scratch.discard_index();
        let tree = scratch.git(&["read-tree", commit], true).and_then(|()| {
            let listed = scratch.list(&["--cached", "--ignored"], untracked_folders)?;
            let mut left = Vec::new();
            for path in records(&listed).filter(|path| is_file_at(&self.workspace, path)) {
                left.extend_from_slice(path);
                left.push(0);
            }
            if left.is_empty() {
                return Ok(commit.to_owned());
            }
            scratch.remove_entries(&left)?;
            scratch.git_stdout(&["write-tree"], true)
        });
        scratch.discard_index();
        tree
    }

    fn list(&self, kinds: &[&str], untracked_folders: bool) -> Result<Vec<u8>, String> {
        let mut args = vec!["ls-files", "-z"];
        args.extend(kinds);
        args.push("--exclude-standard");
        let excludes = UNTRACKED_FOLDERS.map(|name| format!("--exclude={name}/"));
        if untracked_folders {
            args.extend(excludes.iter().map(String::as_str));
        }
        self.git_bytes(&args, None, true)
    }

    fn changes(
        &self,
        untracked_folders: bool,
        limits: Limits,
    ) -> Result<(usize, Vec<StandIn>), String> {
        let listed = self.list(&["--others", "--modified"], untracked_folders)?;
        let mut changed = 0;
        let mut stand_ins = Vec::new();
        for path in records(&listed).filter(|path| !path.ends_with(b"/")) {
            changed += 1;
            if changed > limits.changes {
                continue;
            }
            let file = self.workspace.join(path_from_bytes(path));
            let Ok(metadata) = std::fs::symlink_metadata(&file) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let reason = if metadata.len() > limits.file_bytes {
                format!("Over {} bytes", limits.file_bytes)
            } else if std::fs::File::open(&file)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied)
            {
                "Not readable".to_owned()
            } else {
                continue;
            };
            stand_ins.push(StandIn {
                path: path.to_vec(),
                metadata,
                reason,
            });
        }
        Ok((changed, stand_ins))
    }

    fn add_all(
        &self,
        nested: &[PathBuf],
        stand_ins: &[StandIn],
        untracked_folders: bool,
    ) -> Result<(), String> {
        let ignored = self.ignored(nested)?;
        let mut pathspecs = b".\0".to_vec();
        let mut exclude = |kind: &str, path: &[u8]| {
            pathspecs.extend_from_slice(format!(":(exclude,{kind})").as_bytes());
            pathspecs.extend_from_slice(path);
            pathspecs.push(0);
        };
        for path in nested.iter().filter(|path| !ignored.contains(path)) {
            exclude("literal", &path_bytes(path));
        }
        for file in stand_ins {
            exclude("literal", &file.path);
        }
        if untracked_folders {
            for name in UNTRACKED_FOLDERS {
                exclude("glob", format!("**/{name}/**").as_bytes());
            }
        }
        self.git_with_pathspecs(&["add", "-A"], &pathspecs)
    }

    fn ignored<'a>(&self, nested: &'a [PathBuf]) -> Result<Vec<&'a PathBuf>, String> {
        let mut ignored = Vec::new();
        for path in nested {
            let status = self
                .command(&["check-ignore", "-q", "--"], true)
                .arg(path)
                .output()
                .map_err(|e| format!("failed to run git: {e}"))?
                .status;
            match status.code() {
                Some(0) => ignored.push(path),
                Some(1) => {}
                _ => {
                    return Err(format!(
                        "git check-ignore failed for {}: {status}",
                        path.display()
                    ));
                }
            }
        }
        Ok(ignored)
    }

    pub(super) fn command(&self, args: &[&str], with_index: bool) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(&self.workspace)
            .arg("--git-dir")
            .arg(&self.repo)
            .arg("--work-tree")
            .arg(&self.workspace)
            .args(["-c", "core.quotePath=false"])
            .args(["-c", "core.fsmonitor=false"])
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(["-c", "core.logAllRefUpdates=false"])
            .args(args)
            .env("GIT_AUTHOR_NAME", "Meridian")
            .env("GIT_AUTHOR_EMAIL", "meridian@localhost")
            .env("GIT_COMMITTER_NAME", "Meridian")
            .env("GIT_COMMITTER_EMAIL", "meridian@localhost");
        for key in crate::git::SCRUBBED_ENV {
            command.env_remove(key);
        }
        command
            .env_remove("GIT_AUTHOR_DATE")
            .env_remove("GIT_COMMITTER_DATE");
        if let Some(objects) = &self.objects {
            command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects);
        }
        if with_index {
            command.env("GIT_INDEX_FILE", &self.index);
        }
        command
    }

    pub(super) fn git(&self, args: &[&str], with_index: bool) -> Result<(), String> {
        self.git_bytes(args, None, with_index).map(drop)
    }

    pub(super) fn git_stdout(&self, args: &[&str], with_index: bool) -> Result<String, String> {
        let output = self.git_bytes(args, None, with_index)?;
        Ok(String::from_utf8_lossy(&output).trim().to_owned())
    }

    pub(super) fn git_bytes(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        with_index: bool,
    ) -> Result<Vec<u8>, String> {
        let mut child = self
            .command(args, with_index)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to run git: {e}"))?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            let _ = stdin.write_all(input);
        }
        let output = child
            .wait_with_output()
            .map_err(|e| format!("failed to run git: {e}"))?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }

    pub(super) fn git_patch(&self, args: &[&str], limit: usize) -> Result<String, String> {
        let mut child = self
            .command(args, false)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("failed to run git: {e}"))?;
        let mut patch = Patch::new(limit);
        let read = match child.stdout.take() {
            Some(stdout) => patch.read(BufReader::new(stdout.take(MAX_PATCH_READ))),
            None => Ok(0),
        };
        let stopped = read.as_ref().is_ok_and(|total| *total >= MAX_PATCH_READ);
        if stopped || read.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        read.map_err(|e| format!("failed to read git output: {e}"))?;
        if !stopped && !status.success() {
            return Err(format!("git {} failed: {status}", args.join(" ")));
        }
        Ok(patch.finish())
    }

    fn git_with_pathspecs(&self, args: &[&str], pathspecs: &[u8]) -> Result<(), String> {
        let scratch = self.index.with_extension("pathspecs");
        std::fs::write(&scratch, pathspecs).map_err(|e| e.to_string())?;
        let from_file = format!("--pathspec-from-file={}", scratch.display());
        let mut args = args.to_vec();
        args.extend([from_file.as_str(), "--pathspec-file-nul"]);
        let result = self.git(&args, true);
        let _ = std::fs::remove_file(&scratch);
        result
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
