#[path = "fork/contents.rs"]
mod contents;
#[path = "fork/points.rs"]
mod points;

use chrono::{DateTime, TimeZone, Utc};
use meridian_core::domain::{
    AgentSession, Attachment, CheckpointCapture, CheckpointFile, ContextUsage, InteractionMode,
    MessageStatus, ModelSelection, PermissionDecision, ProviderRequestKind, Run, RunStatus,
    RuntimeMode, Thread, ThreadState, ThreadTitleOrigin, TurnItemKind, TurnItemStatus,
};
use meridian_core::handoff::{MessageFiles, conversation};
use meridian_core::ids::{
    CommandId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId, TurnItemId,
};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, DomainEventKind, EffectIntent, ForkPoint,
    OrchestrationCommand as Command, Orchestrator, SteerOutcome, TerminalRunStatus,
};
use meridian_core::revert::{RepositorySnapshot, RevertResult};
use serde_json::json;
use std::collections::HashSet;

fn at(minute: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap() + chrono::TimeDelta::minutes(minute)
}

struct Chat {
    state: ThreadState,
    id: ThreadId,
    minute: i64,
}

impl Chat {
    fn new() -> Self {
        let id = ThreadId::new();
        let mut chat = Self {
            state: ThreadState::default(),
            id: id.clone(),
            minute: 0,
        };
        chat.run(Command::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: id,
            project_id: ProjectId::new(),
            title: "Fix the parser".into(),
            model_selection: ModelSelection {
                provider_instance_id: "codex".into(),
                model: Some("large".into()),
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::ApprovalRequired,
            interaction_mode: InteractionMode::Plan,
            branch: Some("meridian/original".into()),
            worktree_path: Some("/worktrees/original".into()),
            worktree_isolation: true,
            initial_message: None,
        });
        chat
    }

    fn decide(&self, command: &Command) -> Result<CommandDecision, CommandRejection> {
        Orchestrator::decide(&self.state, command, at(self.minute))
    }

    fn run(&mut self, command: Command) {
        self.minute += 1;
        let decision = self.decide(&command).unwrap();
        for event in &decision.events {
            self.state.apply(event);
        }
    }

    fn queue(&mut self, text: &str, attachments: Vec<Attachment>) -> RunId {
        self.run(Command::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            message_id: MessageId::new(),
            text: text.into(),
            attachments,
            output_schema: None,
        });
        self.state.runs.last().unwrap().id.clone()
    }

    fn start(&mut self, run_id: &RunId) {
        let (command_id, thread_id) = (CommandId::new(), self.id.clone());
        self.run(Command::ProviderTurnPreparing {
            command_id,
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        });
        self.run(Command::ProviderTurnStarted {
            command_id: CommandId::new(),
            thread_id,
            run_id: run_id.clone(),
        });
    }

    fn reply(&mut self, run_id: &RunId, text: &str) {
        self.run(Command::ProviderAssistantMessage {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            message_id: MessageId::new(),
            text: text.into(),
            delta: false,
            stream_timing: None,
        });
    }

    fn finish(&mut self, run_id: &RunId, status: TerminalRunStatus) {
        self.run(Command::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            status,
            error: None,
        });
    }

    fn turn(&mut self, text: &str) -> RunId {
        let run = self.queue(text, vec![]);
        self.start(&run);
        self.reply(&run, &format!("answer to {text}"));
        self.finish(&run, TerminalRunStatus::Completed);
        run
    }

    fn tool(&mut self, run_id: &RunId, parent: Option<&TurnItemId>) -> TurnItemId {
        let item_id = TurnItemId::new();
        self.run(Command::ProviderTurnItemUpdate {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            item_id: item_id.clone(),
            parent_item_id: parent.cloned(),
            kind: TurnItemKind::ToolCall,
            status: TurnItemStatus::Streaming,
            title: Some("tool".into()),
            text: None,
            payload: Some(json!({"launchesAgent": parent.is_none(), "stoppable": true})),
            append_text: false,
        });
        item_id
    }

    fn checkpoint(&mut self, run_id: &RunId) {
        self.run(Command::CheckpointCaptured {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            capture: CheckpointCapture {
                commit_id: Some("after".into()),
                parent_commit_id: Some("before".into()),
                files: vec![CheckpointFile {
                    path: "src/parser.rs".into(),
                    added_lines: 2,
                    removed_lines: 1,
                }],
                diff: Some("the diff".into()),
                repositories: vec![RepositorySnapshot {
                    path: "/elsewhere".into(),
                    key: "key".into(),
                    before: "b".into(),
                    after: "a".into(),
                }],
                ..Default::default()
            },
        });
    }

    fn try_fork(
        &self,
        point: ForkPoint,
    ) -> Result<(ThreadState, CommandDecision), CommandRejection> {
        let fork_id = ThreadId::new();
        let decision = self.decide(&Command::ThreadFork {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            fork_id: fork_id.clone(),
            point,
        })?;
        let mut fork = ThreadState::default();
        let [created] = &decision.events[..] else {
            panic!("a branch is one event, however long it is");
        };
        assert_eq!(created.thread_id, fork_id);
        assert!(matches!(
            created.kind,
            DomainEventKind::ThreadCreated { .. }
        ));
        fork.apply(created);
        let inherited = decision.inherited.clone();
        fork.runs = inherited.runs;
        fork.turn_items = inherited.turn_items;
        fork.runtime_requests = inherited.runtime_requests;
        fork.checkpoints = inherited.checkpoints;
        let messages = inherited.messages.into_iter();
        fork.messages = messages.map(|inherited| inherited.message).collect();
        let pins = decision.effects.iter().map(|effect| match effect {
            EffectIntent::PinForkFiles {
                thread_id,
                fork_id: copy,
                folder,
                ..
            } => (thread_id, copy, folder.as_deref()),
            other => panic!("a branch only copies files: {other:?}"),
        });
        let source = self.state.thread.as_ref().unwrap();
        let own = (source.worktree_isolation).then_some((
            &self.id,
            &fork_id,
            source.worktree_path.as_deref(),
        ));
        assert!(pins.eq(own));
        self.assert_separate(&fork, &fork_id);
        Ok((fork, decision))
    }

    fn after(&self, run_id: &RunId) -> ThreadState {
        let run_id = run_id.clone();
        self.try_fork(ForkPoint::After { run_id }).unwrap().0
    }

    fn assert_separate(&self, fork: &ThreadState, fork_id: &ThreadId) {
        let mut copy = fork.clone();
        copy.thread.as_mut().unwrap().forked_from = None;
        let json = serde_json::to_string(&copy).unwrap();
        let source = &self.state;
        let ids = [self.id.as_str()]
            .into_iter()
            .chain(source.runs.iter().map(|run| run.id.as_str()))
            .chain(source.messages.iter().map(|message| message.id.as_str()))
            .chain(source.turn_items.iter().map(|item| item.id.as_str()))
            .chain(source.runtime_requests.iter().map(|ask| ask.id.as_str()))
            .chain(source.checkpoints.iter().map(|point| point.id.as_str()));
        for id in ids {
            assert!(!json.contains(id), "the fork still refers to {id}");
        }
        let runs = fork.runs.iter().map(|run| &run.id).collect::<HashSet<_>>();
        let items = fork.turn_items.iter().map(|item| &item.id);
        let items = items.collect::<HashSet<_>>();
        assert!(fork.runs.iter().all(|run| run.thread_id == *fork_id));
        assert!(fork.runs.iter().all(Run::is_inherited));
        for item in &fork.turn_items {
            assert!(item.run_id.as_ref().is_none_or(|run| runs.contains(run)));
            let parent = item.parent_item_id.as_ref();
            assert!(parent.is_none_or(|parent| items.contains(parent)));
            assert!(!item.status.is_open());
        }
        let ordered = fork.runs.iter().map(|run| run.ordinal);
        assert!(ordered.eq(1..=fork.runs.len() as u32));
        let ordered = fork.turn_items.iter().map(|item| item.ordinal);
        assert!(ordered.eq(1..=fork.turn_items.len() as u32));
    }
}

fn texts(state: &ThreadState) -> Vec<&str> {
    let items = state.turn_items.iter();
    items.filter_map(|item| item.text.as_deref()).collect()
}

fn thread(state: &ThreadState) -> &Thread {
    state.thread.as_ref().unwrap()
}
