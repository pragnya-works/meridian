//! What happens to an approval that the agent no longer waits for.

use async_trait::async_trait;
use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, ProviderRequestKind, RunStatus,
    RuntimeMode,
};
use meridian_core::ids::{MessageId, ProjectId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{MessageInput, TerminalRunStatus};
use meridian_provider::{
    PermissionRequest, ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError,
    ProviderEvent, ProviderRegistry, ProviderTurnRequest,
};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use std::sync::Arc;
use tokio::sync::{Notify, mpsc};
use tokio::time::{Duration, timeout};

const DEADLINE: Duration = Duration::from_secs(10);

/// Asks for approval, takes the request back, and works on until released.
#[derive(Default)]
struct Withdraws {
    released: Notify,
}

#[async_trait]
impl ProviderDriver for Withdraws {
    fn instance_id(&self) -> &str {
        "withdraws"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "withdraws".into(),
            display_name: "Withdraws".into(),
            driver: "test".into(),
            capabilities: ProviderCapabilities::default(),
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let (thread_id, run_id) = (request.thread.id, request.run.id);
        let request_id = RuntimeRequestId::new();
        let (kind, prompt) = (ProviderRequestKind::Command, "Run `make`".to_owned());
        for event in [
            ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            },
            ProviderEvent::PermissionRequested {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                request_id: request_id.clone(),
                parent_item_id: None,
                kind: kind.clone(),
                prompt: prompt.clone(),
                payload: None,
            },
            ProviderEvent::PermissionWithdrawn {
                thread_id: thread_id.clone(),
                request_id: request_id.clone(),
            },
        ] {
            events.send(event).await.unwrap();
        }
        let asked = PermissionRequest {
            request_id,
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            kind,
            prompt,
            payload: None,
        };
        // Whoever waits for the answer is let go too.
        let decision = request.permission_handler.request_permission(asked).await?;
        assert_eq!(decision, PermissionDecision::Cancel);
        self.released.notified().await;
        let finished = ProviderEvent::TurnFinished {
            thread_id,
            run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        };
        events.send(finished).await.unwrap();
        Ok(())
    }
}

#[tokio::test]
async fn a_withdrawn_approval_closes_while_the_run_goes_on() {
    let provider = Arc::new(Withdraws::default());
    let mut providers = ProviderRegistry::default();
    providers.register(provider.clone());
    let store = Store::open_in_memory().await.unwrap();
    let runtime = Runtime::new(store, providers).await.unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Approvals".into(),
            workspace_root: "/tmp/meridian-approvals".into(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Approvals".into(),
            model_selection: ModelSelection {
                provider_instance_id: "withdraws".into(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::ApprovalRequired,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "Go".into(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();

    let mut released = false;
    let run = timeout(DEADLINE, async {
        loop {
            let state = runtime.load_thread(thread_id.clone()).await.unwrap();
            let closed = state
                .runtime_requests
                .iter()
                .any(|request| request.resolved_at.is_some());
            if closed && !released {
                let request = &state.runtime_requests[0];
                assert_eq!(request.decision, Some(PermissionDecision::Cancel));
                assert_eq!(state.runs[0].status, RunStatus::Running);
                released = true;
                provider.released.notify_one();
            }
            if state.runs[0].status.is_terminal() {
                return state.runs[0].clone();
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .expect("the approval stayed open");
    assert!(released);
    assert_eq!((run.status, run.error), (RunStatus::Completed, None));
}
