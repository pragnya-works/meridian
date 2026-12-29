mod recovery;

use super::{AppModel, ThreadStatus};
use crate::client::{ClientCommand, ClientUpdate};
use chrono::{Duration, TimeZone, Utc};
use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, ProviderRequestKind, RuntimeMode,
    ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{
    MessageInput, OrchestrationCommand, Orchestrator, TerminalRunStatus,
};
use meridian_store::StoredEvent;

struct Fixture {
    state: ThreadState,
    sequence: i64,
    clock: chrono::DateTime<Utc>,
    reply_id: MessageId,
}

impl Fixture {
    fn new() -> Self {
        Self {
            state: ThreadState::default(),
            sequence: 0,
            clock: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            reply_id: MessageId::new(),
        }
    }

    fn run(&mut self, command: OrchestrationCommand) -> Vec<StoredEvent> {
        self.clock += Duration::seconds(1);
        let decision = Orchestrator::decide(&self.state, &command, self.clock).unwrap();
        decision
            .events
            .into_iter()
            .map(|event| {
                self.state.apply(&event);
                self.sequence += 1;
                StoredEvent {
                    sequence: self.sequence,
                    event,
                }
            })
            .collect()
    }

    fn thread_id(&self) -> ThreadId {
        self.state.thread.as_ref().unwrap().id.clone()
    }

    fn run_id(&self) -> RunId {
        self.state.runs.last().unwrap().id.clone()
    }

    fn create(&mut self, text: &str) -> Vec<StoredEvent> {
        self.run(OrchestrationCommand::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: ThreadId::new(),
            project_id: ProjectId::new(),
            title: "Thread".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "replay".to_owned(),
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
                text: text.to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
    }

    fn assistant(&mut self, text: &str) -> Vec<StoredEvent> {
        let (thread_id, run_id) = (self.thread_id(), self.run_id());
        self.run(OrchestrationCommand::ProviderAssistantMessage {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            message_id: self.reply_id.clone(),
            text: text.to_owned(),
            delta: true,
            stream_timing: None,
        })
    }

    fn finish(&mut self) -> Vec<StoredEvent> {
        let (thread_id, run_id) = (self.thread_id(), self.run_id());
        self.run(OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        })
    }
}

fn assistant_text(model: &AppModel) -> String {
    model
        .thread
        .as_ref()
        .unwrap()
        .messages
        .iter()
        .filter(|message| message.role == meridian_core::domain::MessageRole::Assistant)
        .map(|message| message.text.clone())
        .collect()
}

#[test]
fn events_during_a_thread_load_are_replayed_onto_the_snapshot() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    let created = fixture.create("hello");
    model.apply(ClientUpdate::Events(created));
    let thread_id = fixture.thread_id();

    let commands = model.select_thread(thread_id.clone());
    assert!(
        matches!(commands.as_slice(), [ClientCommand::LoadThread { thread_id: id, .. }] if *id == thread_id)
    );
    let snapshot = fixture.state.clone();
    model.apply(ClientUpdate::Events(fixture.assistant("Hi")));
    model.apply(ClientUpdate::Events(fixture.assistant(" there")));
    assert!(
        model.thread.is_none(),
        "nothing renders until the load lands"
    );

    model.apply(ClientUpdate::ThreadState {
        load_id: 1,
        thread_id: thread_id.clone(),
        state: Box::new(snapshot),
    });
    assert_eq!(assistant_text(&model), "Hi there");
    assert!(!model.is_loading_thread());

    model.apply(ClientUpdate::Events(fixture.assistant("!")));
    assert_eq!(assistant_text(&model), "Hi there!");
    assert_eq!(model.thread.as_ref(), Some(&fixture.state));
}

#[test]
fn a_late_load_for_a_previous_selection_is_ignored() {
    let mut first = Fixture::new();
    let mut second = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(first.create("one")));
    model.apply(ClientUpdate::Events(second.create("two")));

    model.select_thread(first.thread_id());
    model.select_thread(second.thread_id());
    model.apply(ClientUpdate::ThreadState {
        load_id: 1,
        thread_id: first.thread_id(),
        state: Box::new(first.state.clone()),
    });
    assert!(model.thread.is_none());
    assert!(model.is_loading_thread());

    model.apply(ClientUpdate::ThreadState {
        load_id: 2,
        thread_id: second.thread_id(),
        state: Box::new(second.state.clone()),
    });
    assert_eq!(model.thread.as_ref(), Some(&second.state));
}

#[test]
fn reopening_a_thread_ignores_the_first_load_and_keeps_buffered_text() {
    let mut first = Fixture::new();
    let mut second = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(first.create("one")));
    model.apply(ClientUpdate::Events(second.create("two")));
    let snapshot = first.state.clone();

    model.select_thread(first.thread_id());
    model.select_thread(second.thread_id());
    model.select_thread(first.thread_id());
    model.apply(ClientUpdate::ThreadState {
        load_id: 1,
        thread_id: first.thread_id(),
        state: Box::new(snapshot.clone()),
    });
    assert!(model.thread.is_none());
    model.apply(ClientUpdate::Events(first.assistant("new text")));
    model.apply(ClientUpdate::ThreadState {
        load_id: 3,
        thread_id: first.thread_id(),
        state: Box::new(snapshot),
    });
    assert_eq!(assistant_text(&model), "new text");
}

#[test]
fn stale_thread_lists_do_not_roll_back_newer_snapshots() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    fixture.create("hi");
    let stale = fixture.state.thread.clone().unwrap();
    let mut renamed = stale.clone();
    renamed.title = "Renamed".to_owned();
    renamed.updated_at = stale.updated_at + Duration::seconds(5);
    let created_later = {
        let mut other = Fixture::new();
        other.create("later");
        other.state.thread.unwrap()
    };

    model.apply(ClientUpdate::Threads(vec![renamed.clone()]));
    model.apply(ClientUpdate::Threads(vec![stale]));
    model.apply(ClientUpdate::Threads(vec![created_later.clone()]));

    assert_eq!(model.threads.len(), 2, "list responses merge, never drop");
    let kept = model.threads.iter().find(|t| t.id == renamed.id).unwrap();
    assert_eq!(kept.title, "Renamed");
}

fn deletion(fixture: &mut Fixture) -> Vec<StoredEvent> {
    let thread_id = fixture.thread_id();
    let run_id = fixture.run_id();
    fixture.run(OrchestrationCommand::RunCancelQueued {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id,
    });
    fixture.run(OrchestrationCommand::ThreadArchive {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        archived: true,
    });
    fixture.run(OrchestrationCommand::ThreadDelete {
        command_id: CommandId::new(),
        thread_id,
        archived_before: None,
    })
}

#[test]
fn a_deleted_thread_leaves_and_stale_lists_or_loads_cannot_restore_it() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(fixture.create("bye")));
    let thread_id = fixture.thread_id();
    let summary = fixture.state.thread.clone().unwrap();
    let snapshot = fixture.state.clone();
    model.select_thread(thread_id.clone());

    model.apply(ClientUpdate::Events(deletion(&mut fixture)));
    assert!(model.threads.is_empty());
    assert_eq!(model.selected_thread, None);
    assert!(!model.is_loading_thread());
    assert_eq!(model.thread_status(&thread_id), ThreadStatus::Idle);

    model.apply(ClientUpdate::ThreadState {
        load_id: 1,
        thread_id: thread_id.clone(),
        state: Box::new(snapshot),
    });
    model.apply(ClientUpdate::Threads(vec![summary]));
    assert!(model.threads.is_empty());
    assert!(model.thread.is_none());
}

#[test]
fn the_first_list_after_connecting_drops_threads_deleted_while_away() {
    let mut gone = Fixture::new();
    let mut kept = Fixture::new();
    let mut created_meanwhile = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(gone.create("old")));
    model.apply(ClientUpdate::Events(kept.create("still here")));
    model.select_thread(gone.thread_id());

    model.apply(ClientUpdate::Disconnected);
    model.apply(ClientUpdate::Connected);
    model.apply(ClientUpdate::Events(created_meanwhile.create("new")));
    model.apply(ClientUpdate::Threads(vec![
        kept.state.thread.clone().unwrap(),
    ]));
    let mut ids = model
        .threads
        .iter()
        .map(|thread| thread.id.clone())
        .collect::<Vec<_>>();
    ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    let mut expected = vec![kept.thread_id(), created_meanwhile.thread_id()];
    expected.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    assert_eq!(ids, expected);
    assert_eq!(
        model.selected_thread, None,
        "the deleted selection is cleared"
    );

    model.apply(ClientUpdate::Threads(vec![]));
    assert_eq!(model.threads.len(), 2);
}

#[test]
fn thread_status_follows_runs_and_approvals_without_loading_the_thread() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(fixture.create("go")));
    let thread_id = fixture.thread_id();
    assert_eq!(model.thread_status(&thread_id), ThreadStatus::Working);

    let request_id = RuntimeRequestId::new();
    let (tid, run_id) = (fixture.thread_id(), fixture.run_id());
    model.apply(ClientUpdate::Events(fixture.run(
        OrchestrationCommand::ProviderPermissionRequest {
            command_id: CommandId::new(),
            thread_id: tid.clone(),
            run_id,
            request_id: request_id.clone(),
            parent_item_id: None,
            kind: ProviderRequestKind::Command,
            prompt: "run ls".to_owned(),
            payload: None,
        },
    )));
    assert_eq!(model.thread_status(&thread_id), ThreadStatus::NeedsApproval);

    model.apply(ClientUpdate::Events(fixture.run(
        OrchestrationCommand::PermissionResolve {
            command_id: CommandId::new(),
            thread_id: tid,
            request_id,
            decision: PermissionDecision::Accept,
        },
    )));
    assert_eq!(model.thread_status(&thread_id), ThreadStatus::Working);

    model.apply(ClientUpdate::Events(fixture.finish()));
    assert_eq!(model.thread_status(&thread_id), ThreadStatus::Idle);
}

#[test]
fn a_list_read_before_an_event_does_not_restore_the_previous_agent() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(fixture.create("hi")));
    let before = fixture.state.thread.clone().unwrap();
    model.apply(ClientUpdate::Connected);
    let (thread_id, run_id) = (fixture.thread_id(), fixture.run_id());
    model.apply(ClientUpdate::Events(fixture.run(
        OrchestrationCommand::ProviderTurnStarted {
            command_id: CommandId::new(),
            thread_id,
            run_id,
        },
    )));

    model.apply(ClientUpdate::Threads(vec![before]));

    assert_eq!(
        model.threads[0].last_provider_instance_id.as_deref(),
        Some("replay")
    );
}

#[test]
fn a_list_still_refreshes_a_thread_that_only_streamed_since() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(fixture.create("hi")));
    let mut listed = fixture.state.thread.clone().unwrap();
    listed.last_provider_instance_id = Some("codex".to_owned());
    model.apply(ClientUpdate::Connected);
    model.apply(ClientUpdate::Events(fixture.assistant("delta")));

    model.apply(ClientUpdate::Threads(vec![listed]));

    assert_eq!(model.threads[0].agent_instance_id(), "codex");
}

#[test]
fn resync_reloads_the_selected_thread() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(fixture.create("hi")));
    model.select_thread(fixture.thread_id());
    model.apply(ClientUpdate::ThreadState {
        load_id: 1,
        thread_id: fixture.thread_id(),
        state: Box::new(fixture.state.clone()),
    });

    let commands = model.apply(ClientUpdate::ResyncRequired);
    assert!(
        matches!(commands.as_slice(), [ClientCommand::Refresh, ClientCommand::LoadThread { thread_id: id, .. }] if *id == fixture.thread_id())
    );
    assert!(model.is_loading_thread());
}
