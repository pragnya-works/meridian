//! Staging a workspace into a snapshot's index: the Git plumbing one shadow
//! repository and one workspace share, and the rules for what a snapshot
//! takes in.

use std::borrow::Cow;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

/// The most patch text read for one snapshot.
const MAX_PATCH_READ: u64 = 64 * 1024 * 1024;

/// Fits a patch into a byte budget file by file. Each file that fits is kept
/// whole, so one huge file cannot take the lines of those after it; the first
/// that does not fit gets the room left over, cut on a line.
struct Patch {
    limit: usize,
    kept: Vec<u8>,
    file: Vec<u8>,
    /// The current file already outgrew the budget.
    over: bool,
    spare: Vec<u8>,
}

impl Patch {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            kept: Vec::new(),
            file: Vec::new(),
            over: false,
            spare: Vec::new(),
        }
    }

    /// Returns how many bytes were read. A line longer than the budget is
    /// passed over without being held.
    fn read(&mut self, mut source: impl BufRead) -> std::io::Result<u64> {
        let longest = self.limit as u64 + 1;
        let mut line = Vec::new();
        let mut total = 0;
        let mut inside_line = false;
        loop {
            line.clear();
            let read = source.by_ref().take(longest).read_until(b'\n', &mut line)?;
            if read == 0 {
                return Ok(total);
            }
            total += read as u64;
            if !inside_line {
                self.line(&line);
            }
            inside_line = !line.ends_with(b"\n");
        }
    }

    fn line(&mut self, line: &[u8]) {
        if line.starts_with(b"diff --git ") {
            self.end_file();
        }
        self.over |= self.file.len() + line.len() > self.limit;
        if !self.over {
            self.file.extend_from_slice(line);
        }
    }

    fn end_file(&mut self) {
        if !self.over && self.kept.len() + self.file.len() <= self.limit {
            self.kept.append(&mut self.file);
        } else if self.spare.is_empty() {
            self.spare = std::mem::take(&mut self.file);
        }
        self.file.clear();
        self.over = false;
    }

    fn finish(mut self) -> String {
        self.end_file();
        let room = (self.limit - self.kept.len()).min(self.spare.len());
        if let Some(end) = self.spare[..room].iter().rposition(|byte| *byte == b'\n') {
            self.kept.extend_from_slice(&self.spare[..=end]);
        }
        String::from_utf8_lossy(&self.kept).into_owned()
    }
}

/// [`Patch`] for patches already in memory, such as several joined.
pub(super) fn fit_patch(patch: &str, limit: usize) -> String {
    let mut fitted = Patch::new(limit);
    for line in patch.split_inclusive('\n') {
        fitted.line(line.as_bytes());
    }
    fitted.finish()
}

/// Keeps snapshots byte for byte what is on disk. Line-ending conversion and
/// filters such as Git LFS would otherwise rewrite files, run programs the
/// desktop app may not find, and fail the snapshot when they do.
const ATTRIBUTES: &str = "* -text -ident -filter !working-tree-encoding\n";

/// Why a workspace was not staged.
#[derive(Debug)]
pub(super) enum Unstaged {
    /// The workspace is over a limit; trying again changes nothing.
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

/// What a snapshot holds in place of a file's content. A file rebuilt from a
/// commit has no time.
pub(super) fn stand_in_text(reason: &str, size: u64, modified: Option<u128>) -> String {
    let mut text =
        format!("{reason}: recorded by size and time, not content.\nSize: {size} bytes\n");
    if let Some(modified) = modified {
        text.push_str(&format!("Modified: {modified}\n"));
    }
    text
}

/// Whether a snapshot's content is a [`stand_in_text`].
pub(super) fn is_stand_in(content: &[u8]) -> bool {
    /// Longer than any of them.
    const LONGEST: usize = 256;
    let Some(text) = (content.len() <= LONGEST)
        .then(|| std::str::from_utf8(content).ok())
        .flatten()
    else {
        return false;
    };
    let mut lines = text.lines();
    lines
        .next()
        .is_some_and(|line| line.ends_with(": recorded by size and time, not content."))
        && lines
            .next()
            .is_some_and(|line| line.starts_with("Size: ") && line.ends_with(" bytes"))
        && lines
            .next()
            .is_none_or(|line| line.starts_with("Modified: "))
        && lines.next().is_none()
}

/// A file recorded by size and time: over the limit, or unreadable.
struct StandIn {
    path: Vec<u8>,
    metadata: std::fs::Metadata,
    reason: String,
}

pub(super) struct Base {
    pub repo: PathBuf,
    pub workspace: PathBuf,
    /// The staging index for this workspace. It persists between captures,
    /// so Git rehashes only files whose size or time changed.
    pub index: PathBuf,
    /// Another object store to read from, such as the user's repository.
    pub objects: Option<PathBuf>,
}

impl Base {
    /// For work on a shadow repository alone.
    pub(super) fn bare(repo: &Path) -> Self {
        Self {
            workspace: repo.to_owned(),
            index: repo.join("index"),
            repo: repo.to_owned(),
            objects: None,
        }
    }

    /// Sets the shadow repository up for this workspace: content is stored as
    /// it is, and what the workspace's own repository ignores stays out.
    pub(super) fn isolate(&self) -> Result<(), String> {
        let info = self.repo.join("info");
        std::fs::create_dir_all(&info)
            .and_then(|()| std::fs::write(info.join("attributes"), ATTRIBUTES))
            .and_then(|()| std::fs::write(info.join("exclude"), self.ignored_by_owner()))
            .map_err(|e| format!("cannot prepare the snapshot repository: {e}"))
    }

    /// Exclude patterns for what the repository around this workspace
    /// ignores. The shadow repository reads only the `.gitignore` files
    /// inside the workspace; `.git/info/exclude`, and the `.gitignore` files
    /// above a workspace that is a subfolder, are known to the owner alone.
    fn ignored_by_owner(&self) -> Vec<u8> {
        let mut command = Command::new("git");
        command
            .current_dir(&self.workspace)
            .args(["-c", "core.fsmonitor=false", "ls-files", "-z"])
            .args(["--others", "--ignored", "--exclude-standard", "--directory"]);
        for key in crate::git::SCRUBBED_ENV {
            command.env_remove(key);
        }
        // Outside a repository Git fails, and there is nothing to add.
        let Some(output) = command.output().ok().filter(|o| o.status.success()) else {
            return Vec::new();
        };
        let paths = records(&output.stdout).collect::<Vec<_>>();
        // The whole workspace is ignored, as by a repository of dotfiles in
        // the home folder: its rules are not about this project.
        if paths.contains(&b"./".as_slice()) {
            return Vec::new();
        }
        let mut patterns = Vec::new();
        for path in paths {
            patterns.push(b'/');
            for byte in path {
                // A pattern is one line: `?` stands for a line break.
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

    /// Removes the staging index, and the lock of a Git that never finished.
    /// The caller holds the project's lock, so no other capture uses them.
    pub(super) fn discard_index(&self) {
        let _ = std::fs::remove_file(&self.index);
        let mut lock = self.index.clone().into_os_string();
        lock.push(".lock");
        let _ = std::fs::remove_file(lock);
    }

    /// Stages the workspace: every file Git would track, without nested
    /// repositories (each has its own snapshot) and with large files as a
    /// stand-in. `untracked_folders` leaves dependency and build folders out
    /// of a workspace that is not a repository.
    pub(super) fn stage(
        &self,
        nested: &[PathBuf],
        untracked_folders: bool,
        limits: Limits,
    ) -> Result<(), Unstaged> {
        self.forget(nested)?;
        self.forget_ignored(untracked_folders)?;
        let (changed, stand_ins) = self.changes(untracked_folders, limits)?;
        // Nothing new, changed or deleted: the index already is the tree.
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

    /// Drops the index entries of folders that became repositories: they
    /// leave this snapshot for their own.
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

    /// Drops the entries the current ignore rules leave out. Git keeps
    /// following a file it already tracks, so a kept index would go on
    /// recording, say, a `.env` after it was added to `.gitignore`.
    fn forget_ignored(&self, untracked_folders: bool) -> Result<(), String> {
        let listed = self.list(&["--cached", "--ignored"], untracked_folders)?;
        if listed.is_empty() {
            return Ok(());
        }
        self.remove_entries(&listed)
    }

    /// `paths`: NUL-separated and relative to the workspace.
    pub(super) fn remove_entries(&self, paths: &[u8]) -> Result<(), String> {
        self.git_bytes(
            &["update-index", "--force-remove", "-z", "--stdin"],
            Some(paths),
            true,
        )
        .map(drop)
    }

    /// What to compare `tree` with: `commit` without the files that are
    /// ignored now and still on disk: they left the snapshot, the turn did not delete them. Judged
    /// from the tree itself, since every thread in a folder shares the index
    /// and another may have dropped them already.
    pub(super) fn tree_without_ignored(
        &self,
        commit: &str,
        tree: &str,
        untracked_folders: bool,
    ) -> Result<String, String> {
        // Nothing left the tree, so there is nothing to tell apart.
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

    /// How many files are new, changed or deleted since the last snapshot,
    /// and which of them are recorded by size and time.
    fn changes(
        &self,
        untracked_folders: bool,
        limits: Limits,
    ) -> Result<(usize, Vec<StandIn>), String> {
        let listed = self.list(&["--others", "--modified"], untracked_folders)?;
        let mut changed = 0;
        let mut stand_ins = Vec::new();
        // Nested repositories are listed as folders: `path/`.
        for path in records(&listed).filter(|path| !path.ends_with(b"/")) {
            changed += 1;
            if changed > limits.changes {
                // Refused anyway; only the count still matters.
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
                // One file Git cannot open would fail the whole snapshot.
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

    /// `git add -A` of everything but nested repositories, stand-ins and,
    /// outside a repository, dependency and build folders.
    fn add_all(
        &self,
        nested: &[PathBuf],
        stand_ins: &[StandIn],
        untracked_folders: bool,
    ) -> Result<(), String> {
        // Git refuses to exclude what `.gitignore` already leaves out.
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

    /// Stages what stands in for a file's content: its size and time.
    fn add_stand_ins(&self, files: &[StandIn]) -> Result<(), String> {
        if files.is_empty() {
            return Ok(());
        }
        let mut entries = Vec::new();
        for file in files {
            let modified = file
                .metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |time| time.as_nanos());
            let text = stand_in_text(&file.reason, file.metadata.len(), Some(modified));
            let blob = self.git_bytes(
                &["hash-object", "-w", "--stdin"],
                Some(text.as_bytes()),
                false,
            )?;
            let mode = if is_executable(&file.metadata) {
                "100755"
            } else {
                "100644"
            };
            let blob = String::from_utf8_lossy(&blob);
            entries.extend_from_slice(format!("{mode} {}\t", blob.trim()).as_bytes());
            entries.extend_from_slice(&file.path);
            entries.push(0);
        }
        // Replaces the entries of a folder the file took the place of.
        self.git_bytes(
            &["update-index", "-z", "--index-info"],
            Some(&entries),
            true,
        )
        .map(drop)
    }

    /// The nested repositories this workspace's ignore rules leave out:
    /// `check-ignore` exits 0 for an ignored path and 1 for any other.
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
            // Pathspecs read from a file resolve against the working directory.
            .current_dir(&self.workspace)
            .arg("--git-dir")
            .arg(&self.repo)
            .arg("--work-tree")
            .arg(&self.workspace)
            // Unusual file names stay readable in patches.
            .args(["-c", "core.quotePath=false"])
            // Nothing from the user's setup runs on a snapshot.
            .args(["-c", "core.fsmonitor=false"])
            .args(["-c", "core.hooksPath=/dev/null"])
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

    /// Textual output, such as an object id. File names need [`Self::git_bytes`].
    pub(super) fn git_stdout(&self, args: &[&str], with_index: bool) -> Result<String, String> {
        let output = self.git_bytes(args, None, with_index)?;
        Ok(String::from_utf8_lossy(&output).trim().to_owned())
    }

    /// Exact output: names may start with spaces or hold any byte but NUL.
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
            // A Git that stops early explains itself on stderr below.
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

    /// A patch fitted into `limit` bytes as Git writes it, so a huge one is
    /// never held in memory. See [`Patch`].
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
        // Past the read limit Git is stopped; what was read still counts.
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

    /// Runs on NUL-separated pathspecs, from a file: the list has no length
    /// limit there, unlike arguments.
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

/// Whether a file is still at `path`; a folder in its place is not it.
pub(super) fn is_file_at(workspace: &Path, path: &[u8]) -> bool {
    match std::fs::symlink_metadata(workspace.join(path_from_bytes(path))) {
        Ok(metadata) => !metadata.is_dir(),
        Err(error) => error.kind() == std::io::ErrorKind::PermissionDenied,
    }
}

pub(super) fn records(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    output
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
}

/// Git's spelling of a relative path, byte for byte.
#[cfg(unix)]
fn path_bytes(path: &Path) -> Cow<'_, [u8]> {
    use std::os::unix::ffi::OsStrExt;
    Cow::Borrowed(path.as_os_str().as_bytes())
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Cow<'_, [u8]> {
    Cow::Owned(path.to_string_lossy().replace('\\', "/").into_bytes())
}

#[cfg(unix)]
pub(super) fn path_from_bytes(path: &[u8]) -> Cow<'_, Path> {
    use std::os::unix::ffi::OsStrExt;
    Cow::Borrowed(Path::new(std::ffi::OsStr::from_bytes(path)))
}

#[cfg(not(unix))]
pub(super) fn path_from_bytes(path: &[u8]) -> Cow<'_, Path> {
    Cow::Owned(PathBuf::from(String::from_utf8_lossy(path).into_owned()))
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
