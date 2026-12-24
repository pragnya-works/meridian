use super::READ_TIMEOUT;
use super::failures::failure_text;
use meridian_core::git::{GitFailure, GitFailureKind};
use std::ffi::OsStr;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

pub(super) async fn read(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = git(cwd, args).await.ok()?;
    (output.status == Some(0)).then(|| output.stdout.trim().to_owned())
}

pub(super) struct Output {
    pub(super) status: Option<i32>,
    stdout: String,
    pub(super) stderr: String,
}

impl Output {
    pub(super) fn success(self) -> Result<String, GitFailure> {
        if self.status == Some(0) {
            Ok(self.stdout)
        } else {
            Err(GitFailure::new(
                GitFailureKind::Other,
                failure_text(&self.detail(), "Git failed."),
            ))
        }
    }

    pub(super) fn detail(&self) -> String {
        [self.stderr.trim(), self.stdout.trim()]
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub(super) struct Options<'a> {
    pub(super) timeout: Duration,
    pub(super) stdin: Option<&'a [u8]>,
    pub(super) env: &'a [(&'a str, &'a OsStr)],
}

impl<'a> Options<'a> {
    pub(super) fn read() -> Self {
        Self {
            timeout: READ_TIMEOUT,
            stdin: None,
            env: &[],
        }
    }

    pub(super) fn env(mut self, env: &'a [(&'a str, &'a OsStr)]) -> Self {
        self.env = env;
        self
    }
}

pub(super) async fn git(cwd: &Path, args: &[&str]) -> Result<Output, GitFailure> {
    git_with(cwd, args, Options::read()).await
}

pub(crate) const SCRUBBED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
];

pub(super) async fn git_with(
    cwd: &Path,
    args: &[&str],
    options: Options<'_>,
) -> Result<Output, GitFailure> {
    let mut command = tokio::process::Command::new("git");
    command
        .args(["--no-optional-locks", "-c", "core.quotePath=false"])
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("LC_ALL")
        .env("LC_MESSAGES", "C")
        .stdin(if options.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for key in SCRUBBED_ENV {
        command.env_remove(key);
    }
    for (key, value) in options.env {
        command.env(key, value);
    }
    let mut child = command.spawn().map_err(|error| {
        GitFailure::new(GitFailureKind::Other, format!("Couldn’t run git: {error}"))
    })?;
    if let Some(input) = options.stdin
        && let Some(mut stdin) = child.stdin.take()
    {
        stdin
            .write_all(input)
            .await
            .map_err(|error| GitFailure::new(GitFailureKind::Other, error.to_string()))?;
    }
    let output = tokio::time::timeout(options.timeout, child.wait_with_output())
        .await
        .map_err(|_| {
            GitFailure::new(
                GitFailureKind::TimedOut,
                format!(
                    "git {} didn’t finish within {} seconds.",
                    args.first().copied().unwrap_or_default(),
                    options.timeout.as_secs()
                ),
            )
        })?
        .map_err(|error| GitFailure::new(GitFailureKind::Other, error.to_string()))?;
    Ok(Output {
        status: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}
