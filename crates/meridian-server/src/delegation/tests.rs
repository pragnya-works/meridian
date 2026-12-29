mod drivers;
mod reports;
mod requests;
mod stage;
mod tokens;
mod turns;

use super::turn::Turn;
use super::*;
use crate::played::{Played, Prompted};
use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, Run, RunStatus,
    RuntimeMode, Thread,
};
use meridian_core::ids::{MessageId, ProjectId, RunId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{
    AutoPermissionHandler, IsolatedPrompt, ProviderEvent, ProviderTurnRequest, SteerDelivery,
};
use stage::Stage;
use tokio::sync::{mpsc, oneshot};

fn idle_turn() -> Turn {
    let (driver, _) = Played::new();
    let events = mpsc::channel(1).0;
    Turn::new(request(), driver, events, watch::Sender::default())
}

fn request() -> ProviderTurnRequest {
    let now = Utc::now();
    let (thread_id, run_id, message_id) = (ThreadId::new(), RunId::new(), MessageId::new());
    ProviderTurnRequest {
        thread: Thread {
            id: thread_id.clone(),
            project_id: ProjectId::new(),
            title: "Work".to_owned(),
            title_state: Default::default(),
            model_selection: ModelSelection {
                provider_instance_id: "played".to_owned(),
                model: Some("smart".to_owned()),
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            queue_paused: false,
            created_at: now,
            updated_at: now,
            archived_at: None,
            settled_at: None,
            context_usage: None,
            last_provider_instance_id: None,
            agent_session: None,
            forked_from: None,
            rewind: None,
        },
        run: Run {
            id: run_id.clone(),
            thread_id: thread_id.clone(),
            ordinal: 1,
            status: RunStatus::Preparing,
            trigger_message_id: Some(message_id.clone()),
            root_node_id: None,
            created_at: now,
            started_at: None,
            completed_at: None,
            error: None,
            metadata: Default::default(),
        },
        prompt: message(&thread_id, &run_id, "go"),
        attachments: vec![],
        workspace_root: std::env::temp_dir().display().to_string(),
        permission_handler: Arc::new(AutoPermissionHandler),
        conversation: Default::default(),
        tool_servers: vec![],
    }
}

fn message(thread_id: &ThreadId, run_id: &RunId, text: &str) -> Message {
    let now = Utc::now();
    Message {
        id: MessageId::new(),
        thread_id: thread_id.clone(),
        run_id: Some(run_id.clone()),
        role: MessageRole::User,
        text: text.to_owned(),
        attachments: vec![],
        status: MessageStatus::Completed,
        created_at: now,
        updated_at: now,
    }
}
