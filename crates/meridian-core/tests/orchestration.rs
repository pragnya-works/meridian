#[path = "orchestration/archive.rs"]
mod archive;
#[path = "orchestration/messages.rs"]
mod messages;
#[path = "orchestration/output.rs"]
mod output;
#[path = "orchestration/queue.rs"]
mod queue;
#[path = "orchestration/settings.rs"]
mod settings;
#[path = "orchestration/titles.rs"]
mod titles;
#[path = "orchestration/usage.rs"]
mod usage;

use chrono::{TimeZone, Utc};
use meridian_core::domain::{
    InteractionMode, MessageRole, ModelSelection, RunStatus, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, EffectIntent, MessageInput, OrchestrationCommand, Orchestrator,
};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

fn selection() -> ModelSelection {
    ModelSelection {
        provider_instance_id: "replay".to_owned(),
        model: Some("replay-small".to_owned()),
        options: Default::default(),
    }
}

fn create_command(
    thread_id: ThreadId,
    initial_message: Option<MessageInput>,
) -> OrchestrationCommand {
    OrchestrationCommand::ThreadCreate {
        command_id: CommandId::new(),
        thread_id,
        project_id: ProjectId::new(),
        title: "Test thread".to_owned(),
        model_selection: selection(),
        runtime_mode: RuntimeMode::FullAccess,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        initial_message,
    }
}

fn apply(state: &mut ThreadState, decision: &CommandDecision) {
    for event in &decision.events {
        state.apply(event);
    }
}

#[test]
fn thread_create_commits_initial_message_and_run_atomically() {
    let thread_id = ThreadId::new();
    let decision = Orchestrator::decide(
        &ThreadState::default(),
        &create_command(
            thread_id,
            Some(MessageInput {
                message_id: MessageId::new(),
                text: "Implement the harness".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        ),
        now(),
    )
    .unwrap();

    assert_eq!(decision.events.len(), 4);
    assert_eq!(decision.effects.len(), 1);
    assert!(matches!(
        decision.effects[0],
        EffectIntent::StartProviderTurn { .. }
    ));

    let mut state = ThreadState::default();
    apply(&mut state, &decision);
    assert!(state.thread.is_some());
    assert_eq!(state.messages[0].role, MessageRole::User);
    assert_eq!(state.runs[0].status, RunStatus::Queued);
    assert_eq!(state.runs[0].ordinal, 1);
}

#[test]
fn dispatching_a_message_creates_a_durable_queued_run() {
    let thread_id = ThreadId::new();
    let mut state = ThreadState::default();
    let first =
        Orchestrator::decide(&state, &create_command(thread_id.clone(), None), now()).unwrap();
    apply(&mut state, &first);

    let decision = Orchestrator::decide(
        &state,
        &OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id,
            message_id: MessageId::new(),
            text: "hello".to_owned(),
            attachments: vec![],
            output_schema: None,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &decision);

    assert_eq!(state.runs.len(), 1);
    assert_eq!(state.runs[0].status, RunStatus::Queued);
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.turn_items.len(), 1);
}

fn started_thread() -> (ThreadState, ThreadId, meridian_core::ids::RunId) {
    let thread_id = ThreadId::new();
    let mut state = ThreadState::default();
    let create = Orchestrator::decide(
        &state,
        &create_command(
            thread_id.clone(),
            Some(MessageInput {
                message_id: MessageId::new(),
                text: "go".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        ),
        now(),
    )
    .unwrap();
    apply(&mut state, &create);
    let run_id = state.runs[0].id.clone();
    (state, thread_id, run_id)
}
