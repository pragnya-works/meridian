use async_trait::async_trait;
use meridian_core::git::PullRequestRef;
use meridian_provider::{
    IsolatedPrompt, ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError,
    ProviderEvent, ProviderTurnRequest, ReplayProvider,
};
use meridian_server::hosting::{HostAdapter, HostCapabilities, HostingInfo, PullRequestRequest};
use std::path::Path;
use std::sync::Mutex;

pub(super) struct WritingAgent;

#[async_trait]
impl ProviderDriver for WritingAgent {
    fn instance_id(&self) -> &str {
        "writer"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "writer".to_owned(),
            display_name: "Writer".to_owned(),
            driver: "test".to_owned(),
            capabilities: ProviderCapabilities {
                isolated_prompts: true,
                ..ProviderCapabilities::default()
            },
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let (thread_id, run_id) = (request.thread.id.clone(), request.run.id.clone());
        events
            .send(ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        let cwd = request
            .thread
            .worktree_path
            .clone()
            .unwrap_or(request.workspace_root.clone());
        std::fs::write(Path::new(&cwd).join(&request.prompt.text), "agent work\n")
            .map_err(|error| ProviderError::Runtime(error.to_string()))?;
        events
            .send(ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: meridian_core::orchestration::TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }

    async fn answer_isolated_prompt(
        &self,
        request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        ReplayProvider::default()
            .answer_isolated_prompt(request)
            .await
    }
}

#[derive(Default)]
pub(super) struct RecordingHost {
    pub(super) opened: Mutex<Vec<(String, String, String, bool)>>,
}

#[async_trait]
impl HostAdapter for RecordingHost {
    fn info(&self) -> HostingInfo {
        HostingInfo {
            name: "Test host".to_owned(),
            capabilities: HostCapabilities {
                pull_requests: true,
                draft_pull_requests: true,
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
        head: &str,
    ) -> Result<Option<PullRequestRef>, meridian_core::git::GitFailure> {
        let opened = self.opened.lock().unwrap();
        Ok(opened
            .iter()
            .position(|(opened_head, ..)| opened_head == head)
            .map(|index| pull_request(index + 1)))
    }

    async fn create_pull_request(
        &self,
        _cwd: &Path,
        _remote_url: &str,
        request: &PullRequestRequest<'_>,
    ) -> Result<PullRequestRef, meridian_core::git::GitFailure> {
        let mut opened = self.opened.lock().unwrap();
        opened.push((
            request.head.to_owned(),
            request.base.to_owned(),
            request.title.to_owned(),
            request.draft,
        ));
        Ok(pull_request(opened.len()))
    }
}

pub(super) fn pull_request(number: usize) -> PullRequestRef {
    PullRequestRef {
        number: number as u64,
        url: format!("https://example.test/pull/{number}"),
    }
}
