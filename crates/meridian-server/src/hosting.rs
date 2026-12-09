//! Pull requests through the service that hosts a repository's remote.
//!
//! Each host is an adapter that says which remotes it serves and what it can
//! do. Callers read those capabilities; nothing outside this module branches
//! on a host's name. Meridian never stores host credentials: the GitHub
//! adapter uses the signed-in GitHub CLI.

use async_trait::async_trait;
use meridian_core::git::{GitFailure, GitFailureKind, PullRequestRef};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const HOST_TIMEOUT: Duration = Duration::from_secs(2 * 60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCapabilities {
    pub pull_requests: bool,
    #[serde(default)]
    pub draft_pull_requests: bool,
}

/// What clients may show about the remote's host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostingInfo {
    /// The host's name for display, such as `GitHub`.
    pub name: String,
    pub capabilities: HostCapabilities,
    /// Why the host can't be used yet and how to fix it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_hint: Option<String>,
}

pub struct PullRequestRequest<'a> {
    pub head: &'a str,
    pub base: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub draft: bool,
}

#[async_trait]
pub trait HostAdapter: Send + Sync {
    fn info(&self) -> HostingInfo;

    /// Whether this adapter serves the remote at `url`.
    fn serves(&self, url: &str) -> bool;

    /// The open pull request whose head is `head`, if there is one.
    async fn find_pull_request(
        &self,
        cwd: &Path,
        remote_url: &str,
        head: &str,
    ) -> Result<Option<PullRequestRef>, GitFailure>;

    async fn create_pull_request(
        &self,
        cwd: &Path,
        remote_url: &str,
        request: &PullRequestRequest<'_>,
    ) -> Result<PullRequestRef, GitFailure>;
}

#[derive(Clone)]
pub struct Hosting {
    adapters: Vec<Arc<dyn HostAdapter>>,
}

impl Hosting {
    pub fn new(adapters: Vec<Arc<dyn HostAdapter>>) -> Self {
        Self { adapters }
    }

    /// The adapters this machine can use: GitHub through `gh`.
    pub fn detect() -> Self {
        Self::new(vec![Arc::new(GitHubCli::detect())])
    }

    pub fn for_remote(&self, url: &str) -> Option<&Arc<dyn HostAdapter>> {
        self.adapters.iter().find(|adapter| adapter.serves(url))
    }
}

impl Default for Hosting {
    fn default() -> Self {
        Self::new(vec![])
    }
}

/// GitHub through the GitHub CLI and the account it is signed in to.
pub struct GitHubCli {
    program: Option<PathBuf>,
    search_path: OsString,
}

impl GitHubCli {
    pub fn detect() -> Self {
        let catalog = meridian_provider::catalog::Catalog::from_env();
        Self {
            program: catalog.which("gh"),
            search_path: catalog.search_path().clone(),
        }
    }

    pub fn with_program(program: PathBuf, search_path: OsString) -> Self {
        Self {
            program: Some(program),
            search_path,
        }
    }

    async fn gh(
        &self,
        cwd: &Path,
        args: &[&str],
        stdin: Option<&str>,
    ) -> Result<String, GitFailure> {
        let Some(program) = &self.program else {
            return Err(GitFailure::new(GitFailureKind::HostToolMissing, GH_MISSING));
        };
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .current_dir(cwd)
            .env("PATH", &self.search_path)
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GH_SPINNER_DISABLED", "1")
            .env("NO_COLOR", "1")
            .env("GIT_TERMINAL_PROMPT", "0");
        for key in crate::git::SCRUBBED_ENV {
            command.env_remove(key);
        }
        command
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                GitFailure::new(GitFailureKind::HostToolMissing, GH_MISSING)
            } else {
                GitFailure::new(GitFailureKind::Other, format!("Couldn’t run gh: {error}"))
            }
        })?;
        if let Some(input) = stdin
            && let Some(mut pipe) = child.stdin.take()
        {
            pipe.write_all(input.as_bytes())
                .await
                .map_err(|error| GitFailure::new(GitFailureKind::Other, error.to_string()))?;
        }
        let output = tokio::time::timeout(HOST_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| {
                GitFailure::new(
                    GitFailureKind::TimedOut,
                    "GitHub didn’t answer within two minutes.",
                )
            })?
            .map_err(|error| GitFailure::new(GitFailureKind::Other, error.to_string()))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(classify_gh_failure(&String::from_utf8_lossy(
                &output.stderr,
            )))
        }
    }
}

const GH_MISSING: &str =
    "Install the GitHub CLI and run `gh auth login` to open pull requests from Meridian.";

#[async_trait]
impl HostAdapter for GitHubCli {
    fn info(&self) -> HostingInfo {
        HostingInfo {
            name: "GitHub".to_owned(),
            capabilities: HostCapabilities {
                pull_requests: self.program.is_some(),
                draft_pull_requests: self.program.is_some(),
            },
            setup_hint: self.program.is_none().then(|| GH_MISSING.to_owned()),
        }
    }

    fn serves(&self, url: &str) -> bool {
        github_repository(url).is_some()
    }

    async fn find_pull_request(
        &self,
        cwd: &Path,
        remote_url: &str,
        head: &str,
    ) -> Result<Option<PullRequestRef>, GitFailure> {
        let repository = repository(remote_url)?;
        let output = self
            .gh(
                cwd,
                &[
                    "pr",
                    "list",
                    "--repo",
                    &repository,
                    "--head",
                    head,
                    "--state",
                    "open",
                    "--json",
                    "number,url",
                    "--limit",
                    "1",
                ],
                None,
            )
            .await?;
        #[derive(Deserialize)]
        struct Listed {
            number: u64,
            url: String,
        }
        let listed: Vec<Listed> = serde_json::from_str(output.trim()).map_err(|error| {
            GitFailure::new(
                GitFailureKind::Other,
                format!("gh returned an unexpected pull request list: {error}"),
            )
        })?;
        Ok(listed.into_iter().next().map(|pr| PullRequestRef {
            number: pr.number,
            url: pr.url,
        }))
    }

    async fn create_pull_request(
        &self,
        cwd: &Path,
        remote_url: &str,
        request: &PullRequestRequest<'_>,
    ) -> Result<PullRequestRef, GitFailure> {
        let repository = repository(remote_url)?;
        let mut args = vec![
            "pr",
            "create",
            "--repo",
            &repository,
            "--head",
            request.head,
            "--base",
            request.base,
            "--title",
            request.title,
            "--body-file",
            "-",
        ];
        if request.draft {
            args.push("--draft");
        }
        let output = self.gh(cwd, &args, Some(request.body)).await?;
        output
            .lines()
            .rev()
            .find_map(pull_request_from_url)
            .ok_or_else(|| {
                GitFailure::new(
                    GitFailureKind::Other,
                    "GitHub created the pull request but gh didn’t print its address.",
                )
            })
    }
}

fn repository(remote_url: &str) -> Result<String, GitFailure> {
    github_repository(remote_url).ok_or_else(|| {
        GitFailure::new(
            GitFailureKind::HostUnsupported,
            "This remote isn’t a GitHub repository.",
        )
    })
}

/// `owner/name` for a github.com remote in any of Git's URL forms.
fn github_repository(url: &str) -> Option<String> {
    let url = url.trim();
    let path = if let Some(rest) = url.strip_prefix("git@github.com:") {
        rest
    } else {
        let rest = url.split_once("://")?.1;
        let (authority, path) = rest.split_once('/')?;
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let host = host.split_once(':').map_or(host, |(host, _)| host);
        if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com")
        {
            return None;
        }
        path
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/'))
        .then(|| format!("{owner}/{name}"))
}

fn pull_request_from_url(line: &str) -> Option<PullRequestRef> {
    let url = line.trim();
    let (_, number) = url.rsplit_once("/pull/")?;
    let number = number.trim_end_matches('/').parse().ok()?;
    url.starts_with("https://").then(|| PullRequestRef {
        number,
        url: url.to_owned(),
    })
}

fn classify_gh_failure(stderr: &str) -> GitFailure {
    let lower = stderr.to_lowercase();
    let kind = if lower.contains("gh auth login")
        || lower.contains("not logged in")
        || lower.contains("authentication")
        || lower.contains("http 401")
    {
        GitFailureKind::AuthRequired
    } else if lower.contains("must first push")
        || lower.contains("head sha can't be blank")
        || lower.contains("head ref must be a branch")
    {
        GitFailureKind::NotPushed
    } else if lower.contains("could not resolve")
        || lower.contains("dial tcp")
        || lower.contains("connection refused")
        || lower.contains("timeout")
    {
        GitFailureKind::Network
    } else {
        GitFailureKind::Other
    };
    let message = match kind {
        GitFailureKind::AuthRequired => {
            "The GitHub CLI isn’t signed in. Run `gh auth login`, then try again.".to_owned()
        }
        _ => {
            let text = stderr.trim();
            if text.is_empty() {
                "GitHub refused the pull request.".to_owned()
            } else {
                text[..text.floor_char_boundary(2000)].to_owned()
            }
        }
    };
    GitFailure::new(kind, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_remotes_resolve_in_every_url_form() {
        for url in [
            "https://github.com/shubho0908/meridian.git",
            "https://user:token@github.com/shubho0908/meridian",
            "git@github.com:shubho0908/meridian.git",
            "ssh://git@github.com/shubho0908/meridian.git",
            "ssh://git@github.com:22/shubho0908/meridian/",
        ] {
            assert_eq!(
                github_repository(url).as_deref(),
                Some("shubho0908/meridian"),
                "{url}"
            );
        }
        for url in [
            "https://gitlab.com/a/b.git",
            "git@gitlab.com:a/b.git",
            "/tmp/remote.git",
            "https://github.com/only-owner",
        ] {
            assert_eq!(github_repository(url), None, "{url}");
        }
    }

    #[test]
    fn pull_request_addresses_parse_from_gh_output() {
        assert_eq!(
            pull_request_from_url("https://github.com/o/r/pull/42\n"),
            Some(PullRequestRef {
                number: 42,
                url: "https://github.com/o/r/pull/42".to_owned()
            })
        );
        assert_eq!(pull_request_from_url("Creating pull request for x"), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_github_adapter_passes_the_request_to_gh() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("args");
        let body = temp.path().join("body");
        let script = temp.path().join("gh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat > '{}'\necho 'https://github.com/o/r/pull/7'\n",
                log.display(),
                body.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let adapter = GitHubCli::with_program(script, std::env::var_os("PATH").unwrap_or_default());
        let created = adapter
            .create_pull_request(
                temp.path(),
                "git@github.com:o/r.git",
                &PullRequestRequest {
                    head: "meridian/thr_1",
                    base: "main",
                    title: "Add parser",
                    body: "Body\n- item",
                    draft: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(created.number, 7);
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "pr\ncreate\n--repo\no/r\n--head\nmeridian/thr_1\n--base\nmain\n--title\nAdd parser\n--body-file\n-\n--draft\n"
        );
        assert_eq!(std::fs::read_to_string(&body).unwrap(), "Body\n- item");
    }

    #[test]
    fn a_missing_gh_explains_how_to_set_it_up() {
        let adapter = GitHubCli {
            program: None,
            search_path: OsString::new(),
        };
        assert!(adapter.info().setup_hint.is_some());
        assert_eq!(
            classify_gh_failure("To get started with GitHub CLI, please run:  gh auth login").kind,
            GitFailureKind::AuthRequired
        );
    }
}
