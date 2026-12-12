//! Which agent a thread belongs to as it switches between providers.

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use meridian_core::domain::{
    InteractionMode, ModelSelection, RunStatus, RuntimeMode, Thread, ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, DomainEventKind, MessageInput, OrchestrationCommand, Orchestrator,
    TerminalRunStatus,
};

fn at(minute: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap() + TimeDelta::minutes(minute)
}

fn selection(provider: &str) -> ModelSelection {
    ModelSelection {
        provider_instance_id: provider.to_owned(),
        model: None,
        options: Default::default(),
    }
}

/// A thread driven through the same decisions the server commits.
struct Chat {
    state: ThreadState,
    id: ThreadId,
    minute: i64,
}

impl Chat {
    fn new(provider: &str) -> Self {
        let id = ThreadId::new();
        let mut chat = Self {
            state: ThreadState::default(),
            id: id.clone(),
            minute: 0,
        };
        chat.run(OrchestrationCommand::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: id,
            project_id: ProjectId::new(),
            title: "Chat".to_owned(),
            model_selection: selection(provider),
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
        });
        chat
    }

    fn run(&mut self, command: OrchestrationCommand) -> CommandDecision {
        self.minute += 1;
        let decision = Orchestrator::decide(&self.state, &command, at(self.minute)).unwrap();
        for event in &decision.events {
            self.state.apply(event);
        }
        decision
    }

    fn thread(&self) -> &Thread {
        self.state.thread.as_ref().unwrap()
    }

    fn agent(&self) -> &str {
        self.thread().agent_instance_id()
    }

    fn latest_run(&self) -> RunId {
        self.state.runs.last().unwrap().id.clone()
    }

    fn pick(&mut self, provider: &str) {
        self.run(OrchestrationCommand::ThreadUpdate {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            title: None,
            model_selection: Some(selection(provider)),
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: None,
            branch: None,
            worktree_path: None,
        });
    }

    fn send(&mut self) {
        self.run(OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            message_id: MessageId::new(),
            text: "next".to_owned(),
            attachments: vec![],
            output_schema: None,
        });
    }

    fn start(&mut self) -> CommandDecision {
        let command = OrchestrationCommand::ProviderTurnStarted {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: self.latest_run(),
        };
        self.run(command)
    }

    fn finish(&mut self, status: TerminalRunStatus) {
        let command = OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: self.latest_run(),
            status,
            error: None,
        };
        self.run(command);
    }

    fn complete_turn(&mut self) {
        self.start();
        self.finish(TerminalRunStatus::Completed);
    }
}

fn thread_snapshots(decision: &CommandDecision) -> Vec<&Thread> {
    decision
        .events
        .iter()
        .filter_map(|event| match &event.kind {
            DomainEventKind::ThreadUpdated { thread } => Some(thread),
            _ => None,
        })
        .collect()
}

#[test]
fn the_agent_changes_only_when_the_new_one_takes_a_turn() {
    let mut chat = Chat::new("devin");
    assert_eq!(chat.agent(), "devin", "nothing ran yet: the selected agent");
    chat.complete_turn();

    chat.pick("codex");
    assert_eq!(chat.agent(), "devin", "picking an agent is not using it");
    chat.send();
    assert_eq!(chat.agent(), "devin", "a queued turn has not reached it");
    chat.start();
    assert_eq!(chat.agent(), "codex");
    chat.finish(TerminalRunStatus::Completed);
    assert_eq!(chat.agent(), "codex", "it stays after the chat ends");
}

#[test]
fn the_first_turn_publishes_one_snapshot_with_the_agent_and_the_title_schedule() {
    let mut chat = Chat::new("devin");
    assert_eq!(chat.thread().last_provider_instance_id, None);
    chat.state.thread.as_mut().unwrap().title_state.origin =
        meridian_core::domain::ThreadTitleOrigin::Automatic;

    let decision = chat.start();

    let snapshots = thread_snapshots(&decision);
    assert_eq!(snapshots.len(), 1, "a second snapshot would undo the first");
    assert_eq!(
        snapshots[0].last_provider_instance_id.as_deref(),
        Some("devin")
    );
    assert_eq!(snapshots[0].title_state.scheduled_revision, 1);
    assert_eq!(
        snapshots[0].updated_at,
        at(chat.minute - 1),
        "recording the agent does not reorder threads"
    );
}

#[test]
fn another_turn_on_the_same_agent_does_not_touch_the_thread() {
    let mut chat = Chat::new("devin");
    chat.complete_turn();
    chat.send();
    let updated_at = chat.thread().updated_at;

    let decision = chat.start();

    assert!(thread_snapshots(&decision).is_empty());
    assert_eq!(chat.thread().updated_at, updated_at);
    assert!(
        chat.start().events.is_empty(),
        "a repeated report is ignored"
    );
}

#[test]
fn switching_back_before_sending_keeps_the_agent_that_ran() {
    let mut chat = Chat::new("devin");
    chat.complete_turn();
    for provider in ["codex", "claude", "devin"] {
        chat.pick(provider);
        assert_eq!(chat.agent(), "devin");
    }
}

#[test]
fn a_turn_that_never_reaches_the_new_agent_does_not_change_it() {
    for status in [TerminalRunStatus::Failed, TerminalRunStatus::Interrupted] {
        let mut chat = Chat::new("devin");
        chat.complete_turn();
        chat.pick("codex");
        chat.send();
        chat.finish(status);
        assert_eq!(chat.agent(), "devin");
    }
}

#[test]
fn a_turn_the_new_agent_took_counts_even_if_it_then_fails() {
    let mut chat = Chat::new("devin");
    chat.complete_turn();
    chat.pick("codex");
    chat.send();
    chat.start();
    chat.finish(TerminalRunStatus::Failed);
    assert_eq!(chat.agent(), "codex");
}

#[test]
fn a_follow_up_held_in_a_paused_queue_belongs_to_the_agent_that_runs_it() {
    let mut chat = Chat::new("devin");
    chat.start();
    chat.send();
    let follow_up = chat.latest_run();
    let running = chat.state.runs[0].id.clone();
    chat.run(OrchestrationCommand::ProviderTurnFinished {
        command_id: CommandId::new(),
        thread_id: chat.id.clone(),
        run_id: running,
        status: TerminalRunStatus::Failed,
        error: None,
    });
    assert!(chat.thread().queue_paused);

    chat.pick("codex");
    assert_eq!(chat.agent(), "devin");
    chat.run(OrchestrationCommand::QueueResume {
        command_id: CommandId::new(),
        thread_id: chat.id.clone(),
    });
    assert_eq!(chat.latest_run(), follow_up);
    chat.start();
    assert_eq!(chat.agent(), "codex");
}

/// A thread as saved before the running agent was recorded.
fn saved_without_agent(chat: &mut Chat) {
    let thread = chat.state.thread.as_mut().unwrap();
    thread.last_provider_instance_id = None;
}

#[test]
fn switching_an_older_thread_keeps_the_agent_it_was_on() {
    let mut chat = Chat::new("devin");
    chat.complete_turn();
    saved_without_agent(&mut chat);

    chat.pick("codex");

    assert_eq!(chat.agent(), "devin");
}

#[test]
fn switching_a_thread_that_never_ran_follows_the_picker() {
    let mut chat = Chat::new("devin");
    chat.finish(TerminalRunStatus::Failed);
    assert_eq!(chat.state.runs[0].status, RunStatus::Failed);

    chat.pick("codex");

    assert_eq!(chat.thread().last_provider_instance_id, None);
    assert_eq!(chat.agent(), "codex");
}

#[test]
fn threads_saved_without_the_field_still_load() {
    let chat = Chat::new("devin");
    let mut json = serde_json::to_value(chat.thread()).unwrap();
    assert!(
        json.get("last_provider_instance_id").is_none(),
        "absent until a turn runs, so older builds read the same shape"
    );
    let loaded: Thread = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(loaded.agent_instance_id(), "devin");

    json["last_provider_instance_id"] = "codex".into();
    let loaded: Thread = serde_json::from_value(json).unwrap();
    assert_eq!(loaded.agent_instance_id(), "codex");
}
