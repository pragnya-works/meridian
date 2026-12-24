use meridian_core::domain::ContextUsage;
use meridian_core::ids::ThreadId;
use meridian_provider::{ProviderDriver, ReplayProvider};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) struct TitleProbeProvider {
    pub(super) replay: ReplayProvider,
    pub(super) calls: AtomicUsize,
    pub(super) called: tokio::sync::Notify,
    pub(super) fail_first: bool,
    pub(super) garbage_first: bool,
}

#[async_trait::async_trait]
impl ProviderDriver for TitleProbeProvider {
    fn instance_id(&self) -> &str {
        "replay"
    }

    fn descriptor(&self) -> meridian_provider::ProviderDescriptor {
        self.replay.descriptor()
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        self.replay.start_turn(request, events).await
    }

    async fn answer_isolated_prompt(
        &self,
        request: meridian_provider::IsolatedPrompt,
    ) -> Result<Option<String>, meridian_provider::ProviderError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        self.called.notify_one();
        if self.fail_first && call == 1 {
            return Err(meridian_provider::ProviderError::Runtime(
                "transient title provider failure".to_owned(),
            ));
        }
        if self.garbage_first && call == 1 {
            return Ok(Some("Title: \n".to_owned()));
        }
        self.replay.answer_isolated_prompt(request).await
    }
}

pub(super) struct HeldTurnProvider {
    pub(super) replay: ReplayProvider,
    pub(super) release: tokio::sync::Notify,
}

impl HeldTurnProvider {
    pub(super) fn new() -> Self {
        Self {
            replay: ReplayProvider::default(),
            release: tokio::sync::Notify::new(),
        }
    }
}

#[async_trait::async_trait]
impl ProviderDriver for HeldTurnProvider {
    fn instance_id(&self) -> &str {
        "replay"
    }

    fn descriptor(&self) -> meridian_provider::ProviderDescriptor {
        self.replay.descriptor()
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        let thread_id = request.thread.id;
        let run_id = request.run.id;
        events
            .send(meridian_provider::ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        self.release.notified().await;
        events
            .send(meridian_provider::ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: meridian_core::orchestration::TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        Ok(())
    }

    async fn answer_isolated_prompt(
        &self,
        request: meridian_provider::IsolatedPrompt,
    ) -> Result<Option<String>, meridian_provider::ProviderError> {
        self.replay.answer_isolated_prompt(request).await
    }
}

pub(super) struct FailingProvider;

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for FailingProvider {
    fn instance_id(&self) -> &str {
        "failing"
    }

    async fn start_turn(
        &self,
        _request: meridian_provider::ProviderTurnRequest,
        _events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        Err(meridian_provider::ProviderError::Runtime(
            "process exited before turn start".to_owned(),
        ))
    }
}

pub(super) struct PermissionProbeProvider;

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for PermissionProbeProvider {
    fn instance_id(&self) -> &str {
        "permission-probe"
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        let thread_id = request.thread.id.clone();
        let run_id = request.run.id.clone();
        events
            .send(meridian_provider::ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        let request_id = meridian_core::ids::RuntimeRequestId::new();
        events
            .send(meridian_provider::ProviderEvent::PermissionRequested {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                request_id: request_id.clone(),
                parent_item_id: None,
                kind: meridian_core::domain::ProviderRequestKind::Permission,
                prompt: "Run the test command?".to_owned(),
                payload: None,
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        let decision = request
            .permission_handler
            .request_permission(meridian_provider::PermissionRequest {
                request_id,
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                kind: meridian_core::domain::ProviderRequestKind::Permission,
                prompt: "Run the test command?".to_owned(),
                payload: None,
            })
            .await?;
        assert_eq!(decision, meridian_core::domain::PermissionDecision::Accept);
        events
            .send(meridian_provider::ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: meridian_core::orchestration::TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        Ok(())
    }
}

pub(super) struct ClosingProvider {
    pub(super) inner: ReplayProvider,
    pub(super) closed: tokio::sync::mpsc::UnboundedSender<ThreadId>,
}

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for ClosingProvider {
    fn instance_id(&self) -> &str {
        self.inner.instance_id()
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        self.inner.start_turn(request, events).await
    }

    async fn close_thread(
        &self,
        thread_id: ThreadId,
    ) -> Result<(), meridian_provider::ProviderError> {
        let _ = self.closed.send(thread_id);
        Ok(())
    }
}

pub(super) struct FileWritingProvider(pub(super) &'static str);

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for FileWritingProvider {
    fn instance_id(&self) -> &str {
        self.0
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        let thread_id = request.thread.id.clone();
        let run_id = request.run.id.clone();
        events
            .send(meridian_provider::ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        let path = std::path::Path::new(&request.workspace_root).join("nested-repo/src/lib.rs");
        std::fs::create_dir_all(path.parent().unwrap())
            .map_err(|error| meridian_provider::ProviderError::Runtime(error.to_string()))?;
        std::fs::write(&path, &request.prompt.text)
            .map_err(|error| meridian_provider::ProviderError::Runtime(error.to_string()))?;
        events
            .send(meridian_provider::ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: meridian_core::orchestration::TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        Ok(())
    }
}

pub(super) struct UsageProvider;

#[async_trait::async_trait]
impl meridian_provider::ProviderDriver for UsageProvider {
    fn instance_id(&self) -> &str {
        "replay"
    }

    async fn start_turn(
        &self,
        request: meridian_provider::ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<meridian_provider::ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        use meridian_provider::ProviderEvent;
        let thread_id = request.thread.id.clone();
        let run_id = request.run.id.clone();
        let usage = |used| ProviderEvent::ContextUsage {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            usage: ContextUsage::new(used, Some(250_000)),
        };
        for event in [
            ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            },
            usage(40_000),
            usage(106_000),
            ProviderEvent::TurnFinished {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                status: meridian_core::orchestration::TerminalRunStatus::Completed,
                error: None,
            },
        ] {
            events
                .send(event)
                .await
                .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)?;
        }
        Ok(())
    }
}
