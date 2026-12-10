//! Pull requests through the service that hosts a repository's remote.
//!
//! Each host is an adapter that says which remotes it serves and what it can
//! do. Callers read those capabilities; nothing outside this module branches
//! on a host's name. Meridian never stores host credentials: the GitHub
//! adapter uses the signed-in GitHub CLI.

use async_trait::async_trait;
use meridian_core::git::{GitFailure, GitFailureKind, PullRequestRef};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

const HOST_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// How long a branch's open pull request is trusted before the host is
/// asked again. The panel rereads status every few seconds; the host only
/// needs asking when it could have changed somewhere Meridian can't see.
const PULL_REQUEST_FRESH: Duration = Duration::from_secs(30);
/// A status read waits this long for the host, then reports it unknown.
const PULL_REQUEST_LOOKUP: Duration = Duration::from_secs(10);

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

/// A branch at one commit on one remote.
type BranchKey = (String, String, String);

/// What the host said about a branch, and when: `None` when it couldn't be
/// asked.
type Lookup = (Instant, Option<Option<PullRequestRef>>);

#[derive(Clone)]
pub struct Hosting {
    adapters: Vec<Arc<dyn HostAdapter>>,
    open_pull_requests: Arc<Mutex<HashMap<BranchKey, Lookup>>>,
}

impl Hosting {
    pub fn new(adapters: Vec<Arc<dyn HostAdapter>>) -> Self {
        Self {
            adapters,
            open_pull_requests: Arc::default(),
        }
    }

    /// The pull request open on the host for `branch` at `head`, or `None`
    /// when the host couldn't be asked. Answers are reused for a short while
    /// and for as long as the branch stays at the same commit.
    pub async fn open_pull_request(
        &self,
        cwd: &Path,
        remote_url: &str,
        branch: &str,
        head: &str,
    ) -> Option<Option<PullRequestRef>> {
        let adapter = self
            .for_remote(remote_url)
            .filter(|adapter| adapter.info().capabilities.pull_requests)?;
        let key = (remote_url.to_owned(), branch.to_owned(), head.to_owned());
        let now = Instant::now();
        if let Some((at, known)) = self.lookups().get(&key)
            && now.duration_since(*at) < PULL_REQUEST_FRESH
        {
            return known.clone();
        }
        let known = tokio::time::timeout(
            PULL_REQUEST_LOOKUP,
            adapter.find_pull_request(cwd, remote_url, branch),
        )
        .await
        .ok()
        .and_then(Result::ok);
        self.store(key, now, known.clone());
        known
    }

    /// Records a pull request Meridian just found or opened for `branch`.
    pub fn remember_pull_request(
        &self,
        remote_url: &str,
        branch: &str,
        head: &str,
        pull_request: PullRequestRef,
    ) {
        self.store(
            (remote_url.to_owned(), branch.to_owned(), head.to_owned()),
            Instant::now(),
            Some(Some(pull_request)),
        );
    }

    /// Keeps what the host said as of `asked`, unless something newer
    /// arrived meanwhile: a lookup that started before Meridian opened a
    /// pull request must not overwrite it with "none".
    fn store(&self, key: BranchKey, asked: Instant, known: Option<Option<PullRequestRef>>) {
        let now = Instant::now();
        let mut lookups = self.lookups();
        lookups.retain(|_, (at, _)| now.duration_since(*at) < PULL_REQUEST_FRESH);
        if lookups.get(&key).is_some_and(|(at, _)| *at > asked) {
            return;
        }
        lookups.insert(key, (asked, known));
    }

    fn lookups(&self) -> std::sync::MutexGuard<'_, HashMap<BranchKey, Lookup>> {
        self.open_pull_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
                    "number,url,isCrossRepository",
                    // `--head` matches the branch name in every fork, so
                    // ask for enough to find the one from this repository.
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
        // Meridian pushes the branch to this repository, so a pull request
        // from a fork with the same branch name is someone else's.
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

    struct CountingHost {
        lookups: std::sync::atomic::AtomicUsize,
        answer: Mutex<Result<Option<PullRequestRef>, GitFailure>>,
    }

    #[async_trait]
    impl HostAdapter for CountingHost {
        fn info(&self) -> HostingInfo {
            HostingInfo {
                name: "Test".to_owned(),
                capabilities: HostCapabilities {
                    pull_requests: true,
                    draft_pull_requests: false,
                },
                setup_hint: None,
            }
        }

        fn serves(&self, _url: &str) -> bool {
            true
        }

        async fn find_pull_request(
            &self,
            _cwd: &Path,
            _remote_url: &str,
            _head: &str,
        ) -> Result<Option<PullRequestRef>, GitFailure> {
            self.lookups
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.answer.lock().unwrap().clone()
        }

        async fn create_pull_request(
            &self,
            _cwd: &Path,
            _remote_url: &str,
            _request: &PullRequestRequest<'_>,
        ) -> Result<PullRequestRef, GitFailure> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn open_pull_requests_are_asked_once_per_commit_and_remembered_when_opened() {
        let open = PullRequestRef {
            number: 10,
            url: "https://github.com/o/r/pull/10".to_owned(),
        };
        let host = Arc::new(CountingHost {
            lookups: Default::default(),
            answer: Mutex::new(Ok(Some(open.clone()))),
        });
        let hosting = Hosting::new(vec![host.clone()]);
        let cwd = Path::new(".");
        let lookups = || host.lookups.load(std::sync::atomic::Ordering::SeqCst);
        let ask = |head| hosting.open_pull_request(cwd, "origin", "feature", head);

        assert_eq!(ask("a").await, Some(Some(open.clone())));
        assert_eq!(ask("a").await, Some(Some(open.clone())));
        assert_eq!(lookups(), 1, "status polling reuses the answer");

        // A failed lookup is unknown, not "no pull request", and is reused too.
        *host.answer.lock().unwrap() = Err(GitFailure::new(GitFailureKind::Network, "offline"));
        assert_eq!(ask("b").await, None);
        assert_eq!(ask("b").await, None);
        assert_eq!(lookups(), 2, "a new commit asks again");

        // One Meridian opened is known without asking.
        hosting.remember_pull_request("origin", "feature", "c", open.clone());
        assert_eq!(ask("c").await, Some(Some(open)));
        assert_eq!(lookups(), 2);
    }

    /// A host whose lookup waits until the test releases it with an answer.
    struct GatedHost {
        started: tokio::sync::Notify,
        answer: Mutex<Option<tokio::sync::oneshot::Receiver<Option<PullRequestRef>>>>,
    }

    #[async_trait]
    impl HostAdapter for GatedHost {
        fn info(&self) -> HostingInfo {
            HostingInfo {
                name: "Test".to_owned(),
                capabilities: HostCapabilities {
                    pull_requests: true,
                    draft_pull_requests: false,
                },
                setup_hint: None,
            }
        }

        fn serves(&self, _url: &str) -> bool {
            true
        }

        async fn find_pull_request(
            &self,
            _cwd: &Path,
            _remote_url: &str,
            _head: &str,
        ) -> Result<Option<PullRequestRef>, GitFailure> {
            let answer = self.answer.lock().unwrap().take();
            self.started.notify_one();
            match answer {
                Some(answer) => Ok(answer.await.unwrap_or(None)),
                // Never answers.
                None => std::future::pending().await,
            }
        }

        async fn create_pull_request(
            &self,
            _cwd: &Path,
            _remote_url: &str,
            _request: &PullRequestRequest<'_>,
        ) -> Result<PullRequestRef, GitFailure> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn a_lookup_that_started_before_a_pull_request_opened_cannot_hide_it() {
        let (release, answer) = tokio::sync::oneshot::channel();
        let host = Arc::new(GatedHost {
            started: tokio::sync::Notify::new(),
            answer: Mutex::new(Some(answer)),
        });
        let hosting = Hosting::new(vec![host.clone()]);
        let status = tokio::spawn({
            let hosting = hosting.clone();
            async move {
                hosting
                    .open_pull_request(Path::new("."), "origin", "feature", "a")
                    .await
            }
        });
        host.started.notified().await;
        let opened = PullRequestRef {
            number: 5,
            url: "https://github.com/o/r/pull/5".to_owned(),
        };
        hosting.remember_pull_request("origin", "feature", "a", opened.clone());
        // The host answers the older question: nothing was open then.
        release.send(None).unwrap();
        assert_eq!(status.await.unwrap(), Some(None));
        assert_eq!(
            hosting
                .open_pull_request(Path::new("."), "origin", "feature", "a")
                .await,
            Some(Some(opened)),
            "the stale answer didn't replace the pull request Meridian opened"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_that_never_answers_reads_as_unknown_after_the_lookup_limit() {
        let host = Arc::new(GatedHost {
            started: tokio::sync::Notify::new(),
            answer: Mutex::new(None),
        });
        let hosting = Hosting::new(vec![host]);
        let asked = tokio::time::Instant::now();
        assert_eq!(
            hosting
                .open_pull_request(Path::new("."), "origin", "feature", "a")
                .await,
            None
        );
        assert_eq!(asked.elapsed(), PULL_REQUEST_LOOKUP);
    }

    #[tokio::test]
    async fn hosts_without_pull_requests_and_unserved_remotes_are_not_asked() {
        let hosting = Hosting::default();
        assert_eq!(
            hosting
                .open_pull_request(Path::new("."), "origin", "feature", "a")
                .await,
            None
        );
        let missing_cli = Hosting::new(vec![Arc::new(GitHubCli {
            program: None,
            search_path: OsString::new(),
        })]);
        assert_eq!(
            missing_cli
                .open_pull_request(Path::new("."), "https://github.com/o/r.git", "feature", "a")
                .await,
            None
        );
    }

    #[tokio::test]
    async fn the_github_adapter_ignores_fork_pull_requests_with_the_same_branch_name() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("args");
        let script = temp.path().join("gh");
        let listed = |json: &str| {
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\necho '{json}'\n",
                    log.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            GitHubCli::with_program(script.clone(), std::env::var_os("PATH").unwrap_or_default())
        };
        let adapter = listed(
            r#"[{"number":3,"url":"https://github.com/o/r/pull/3","isCrossRepository":true},{"number":4,"url":"https://github.com/o/r/pull/4","isCrossRepository":false}]"#,
        );
        assert_eq!(
            adapter
                .find_pull_request(temp.path(), "git@github.com:o/r.git", "patch-1")
                .await
                .unwrap(),
            Some(PullRequestRef {
                number: 4,
                url: "https://github.com/o/r/pull/4".to_owned(),
            })
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "pr\nlist\n--repo\no/r\n--head\npatch-1\n--state\nopen\n--json\nnumber,url,isCrossRepository\n--limit\n100\n"
        );
        let forks_only = listed(
            r#"[{"number":3,"url":"https://github.com/o/r/pull/3","isCrossRepository":true}]"#,
        );
        assert_eq!(
            forks_only
                .find_pull_request(temp.path(), "git@github.com:o/r.git", "patch-1")
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            listed("[]")
                .find_pull_request(temp.path(), "git@github.com:o/r.git", "patch-1")
                .await
                .unwrap(),
            None
        );
    }
}
