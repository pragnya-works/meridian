use super::*;
use crate::played::{Played, Prompted};
use crate::{CreateProjectInput, CreateThreadInput};
use meridian_core::domain::{
    InteractionMode, ModelSelection, RuntimeMode, ThreadState, TurnItemKind,
};
use meridian_core::ids::{MessageId, ProjectId};
use meridian_core::orchestration::MessageInput;
use meridian_provider::{ProviderDriver, ProviderEvent};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

const LIMIT: Duration = Duration::from_secs(30);

struct Working {
    runtime: Runtime,
    played: Arc<Played>,
    agent: Prompted,
    thread_id: ThreadId,
    launch: TurnItemId,
}

impl Working {
    async fn new() -> Self {
        let (played, mut prompts) = Played::new();
        let mut providers = ProviderRegistry::default();
        providers.register(played.clone());
        let store = Store::open_in_memory().await.unwrap();
        let runtime = Runtime::new(store, providers).await.unwrap();
        let (project_id, thread_id) = (ProjectId::new(), ThreadId::new());
        let project = CreateProjectInput {
            project_id: project_id.clone(),
            title: "Project".to_owned(),
            workspace_root: std::env::temp_dir().display().to_string(),
        };
        runtime.create_project(project).await.unwrap();
        let thread = CreateThreadInput {
            project_id,
            thread_id: thread_id.clone(),
            title: "Work".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: played.instance_id().to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "go".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        };
        runtime.create_thread(thread).await.unwrap();
        let agent = timeout(LIMIT, prompts.recv()).await.unwrap().unwrap();
        agent.start().await;
        let working = Self {
            runtime,
            played,
            agent,
            thread_id,
            launch: TurnItemId::new(),
        };
        working.launch_is(TurnItemStatus::Streaming).await;
        working
    }

    async fn launch_is(&self, status: TurnItemStatus) {
        self.shows(&self.launch, TurnItemKind::ToolCall, status)
            .await;
    }

    async fn shows(&self, id: &TurnItemId, kind: TurnItemKind, status: TurnItemStatus) {
        let launches = kind == TurnItemKind::ToolCall;
        let update = ProviderEvent::TurnItemUpdate {
            thread_id: self.thread_id.clone(),
            run_id: self.agent.request.run.id.clone(),
            item_id: id.clone(),
            parent_item_id: None,
            kind,
            status: status.clone(),
            title: Some("Helper".to_owned()),
            text: Some("use blue".to_owned()),
            payload: Some(json!({ "launchesAgent": launches })),
            append_text: false,
        };
        self.agent.send(update).await;
        let shown = |state: &ThreadState| {
            let mut items = state.turn_items.iter();
            items.any(|item| item.id == *id && item.status == status)
        };
        let mut events = self.runtime.subscribe_events();
        let seen = async {
            while !shown(&self.state().await) {
                events.recv().await.unwrap();
            }
        };
        timeout(LIMIT, seen).await.unwrap();
    }

    async fn state(&self) -> ThreadState {
        let thread_id = self.thread_id.clone();
        self.runtime.load_thread(thread_id).await.unwrap()
    }

    fn target(&self) -> Target {
        Target {
            thread_id: self.thread_id.clone(),
            run_id: self.agent.request.run.id.clone(),
            launch: self.launch.clone(),
        }
    }

    async fn asked_to_stop(&self) -> String {
        let (thread_id, launch) = (self.thread_id.clone(), self.launch.clone());
        let refused = self.runtime.stop_sub_agent(thread_id, launch).await;
        refused.unwrap_err().to_string()
    }

    async fn told(&self) -> String {
        let (thread_id, launch) = (self.thread_id.clone(), self.launch.clone());
        let text = "use blue".to_owned();
        let refused = self
            .runtime
            .message_sub_agent(thread_id, launch, TurnItemId::new(), text)
            .await;
        refused.unwrap_err().to_string()
    }
}

#[tokio::test]
async fn an_agent_that_can_do_neither_says_so_until_its_sub_agent_ends() {
    let working = Working::new().await;
    let refused = working.asked_to_stop().await;
    assert!(refused.contains("cannot stop one"), "{refused}");
    let refused = working.told().await;
    assert!(refused.contains("does not take messages"), "{refused}");
    working.launch_is(TurnItemStatus::Completed).await;
    for refused in [working.asked_to_stop().await, working.told().await] {
        assert!(refused.contains("no longer working"), "{refused}");
    }
}

#[tokio::test]
async fn a_request_settled_before_it_is_sent_never_reaches_the_agent() {
    let working = Working::new().await;
    let message_id = TurnItemId::new();
    working
        .shows(
            &message_id,
            TurnItemKind::UserMessage,
            TurnItemStatus::Completed,
        )
        .await;
    let before = working.state().await;
    let Runtime {
        store,
        providers,
        tx,
        ..
    } = &working.runtime;
    stop(working.target(), store, providers, tx.clone())
        .await
        .unwrap();
    message(working.target(), message_id, store, providers, tx.clone())
        .await
        .unwrap();
    assert_eq!(working.played.heard(), Vec::<String>::new());
    assert_eq!(working.state().await, before);
}
