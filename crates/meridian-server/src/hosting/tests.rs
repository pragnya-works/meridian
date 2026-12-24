use super::github::{GitHubCli, classify_gh_failure, github_repository, pull_request_from_url};
use super::{
    HostAdapter, HostCapabilities, Hosting, HostingInfo, PULL_REQUEST_LOOKUP, PullRequestRequest,
};
use async_trait::async_trait;
use meridian_core::git::{GitFailure, GitFailureKind, PullRequestRef};
use std::ffi::OsString;
use std::path::Path;
use std::sync::{Arc, Mutex};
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

    *host.answer.lock().unwrap() = Err(GitFailure::new(GitFailureKind::Network, "offline"));
    assert_eq!(ask("b").await, None);
    assert_eq!(ask("b").await, None);
    assert_eq!(lookups(), 2, "a new commit asks again");

    hosting.remember_pull_request("origin", "feature", "c", open.clone());
    assert_eq!(ask("c").await, Some(Some(open)));
    assert_eq!(lookups(), 2);
}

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
    let forks_only =
        listed(r#"[{"number":3,"url":"https://github.com/o/r/pull/3","isCrossRepository":true}]"#);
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
