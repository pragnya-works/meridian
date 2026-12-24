use super::{HOST_TIMEOUT, HostAdapter, HostCapabilities, HostingInfo, PullRequestRequest};
use async_trait::async_trait;
use meridian_core::git::{GitFailure, GitFailureKind, PullRequestRef};
use serde::Deserialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::AsyncWriteExt;

pub struct GitHubCli {
    pub(super) program: Option<PathBuf>,
    pub(super) search_path: OsString,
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
                    "number,url,isCrossRepository",
                    "--limit",
                    "100",
                ],
                None,
            )
            .await?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Listed {
            number: u64,
            url: String,
            is_cross_repository: bool,
        }
        let listed: Vec<Listed> = serde_json::from_str(output.trim()).map_err(|error| {
            GitFailure::new(
                GitFailureKind::Other,
                format!("gh returned an unexpected pull request list: {error}"),
            )
        })?;
        Ok(listed
            .into_iter()
            .find(|pr| !pr.is_cross_repository)
            .map(|pr| PullRequestRef {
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

pub(super) fn github_repository(url: &str) -> Option<String> {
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

pub(super) fn pull_request_from_url(line: &str) -> Option<PullRequestRef> {
    let url = line.trim();
    let (_, number) = url.rsplit_once("/pull/")?;
    let number = number.trim_end_matches('/').parse().ok()?;
    url.starts_with("https://").then(|| PullRequestRef {
        number,
        url: url.to_owned(),
    })
}

pub(super) fn classify_gh_failure(stderr: &str) -> GitFailure {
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
