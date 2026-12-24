mod github;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
pub use github::GitHubCli;
use meridian_core::git::{GitFailure, PullRequestRef};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HOST_TIMEOUT: Duration = Duration::from_secs(2 * 60);
const PULL_REQUEST_FRESH: Duration = Duration::from_secs(30);
const PULL_REQUEST_LOOKUP: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCapabilities {
    pub pull_requests: bool,
    #[serde(default)]
    pub draft_pull_requests: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostingInfo {
    pub name: String,
    pub capabilities: HostCapabilities,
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

    fn serves(&self, url: &str) -> bool;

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

type BranchKey = (String, String, String);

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
