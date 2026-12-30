#[path = "reverts/outcomes.rs"]
mod outcomes;
#[path = "reverts/retention.rs"]
mod retention;

use chrono::{DateTime, Duration, TimeZone, Utc};
use meridian_core::domain::{
    Checkpoint, CheckpointFile, InteractionMode, ModelSelection, RuntimeMode, ThreadState,
};
use meridian_core::git::GitAction;
use meridian_core::ids::{
    CheckpointId, CommandId, GitOperationId, MessageId, ProjectId, RunId, ThreadId,
};
use meridian_core::orchestration::{
    CheckpointCapture, CommandDecision, CommandRejection, DomainEventKind, EffectIntent,
    OrchestrationCommand, Orchestrator, TerminalRunStatus,
};
use meridian_core::revert::{FileRevert, RepositorySnapshot, RevertResult, RevertStatus};

struct Thread {
    id: ThreadId,
    state: ThreadState,
    now: DateTime<Utc>,
}

impl Thread {
    fn new() -> Self {
        let mut thread = Self {
            id: ThreadId::new(),
            state: ThreadState::default(),
            now: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        };
        thread.apply(OrchestrationCommand::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: thread.id.clone(),
            project_id: ProjectId::new(),
            title: "Files".into(),
            model_selection: ModelSelection {
                provider_instance_id: "agent".into(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: None,
        });
        thread
    }

    fn decide(
        &mut self,
        command: &OrchestrationCommand,
    ) -> Result<CommandDecision, CommandRejection> {
        self.now += Duration::seconds(1);
        let decision = Orchestrator::decide(&self.state, command, self.now)?;
        for event in &decision.events {
            self.state.apply(event);
        }
        Ok(decision)
    }

    fn apply(&mut self, command: OrchestrationCommand) -> CommandDecision {
        self.decide(&command).unwrap()
    }

    fn send(&mut self) -> RunId {
        self.apply(OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            message_id: MessageId::new(),
            text: "go".into(),
            attachments: vec![],
            output_schema: None,
        });
        self.state.runs.last().unwrap().id.clone()
    }

    fn start(&mut self, run_id: &RunId) {
        let (thread_id, run_id) = (self.id.clone(), run_id.clone());
        self.apply(OrchestrationCommand::ProviderTurnPreparing {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        });
        self.apply(OrchestrationCommand::ProviderTurnStarted {
            command_id: CommandId::new(),
            thread_id,
            run_id,
        });
    }

    fn finish(&mut self, run_id: &RunId, files: &[&str]) -> CheckpointId {
        self.apply(OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            status: TerminalRunStatus::Completed,
            error: None,
        });
        self.apply(OrchestrationCommand::CheckpointCaptured {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            capture: CheckpointCapture {
                commit_id: Some("after".into()),
                parent_commit_id: Some("before".into()),
                files: files.iter().map(|path| file(path)).collect(),
                ..CheckpointCapture::default()
            },
        });
        self.state.checkpoints.last().unwrap().id.clone()
    }

    fn turn(&mut self, files: &[&str]) -> CheckpointId {
        let run_id = self.send();
        self.start(&run_id);
        self.finish(&run_id, files)
    }

    fn request(&self, checkpoint_id: &CheckpointId, plan: &str) -> OrchestrationCommand {
        OrchestrationCommand::CheckpointRevertRequest {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            checkpoint_id: checkpoint_id.clone(),
            plan: plan.into(),
        }
    }

    fn undo(&self, checkpoint_id: &CheckpointId) -> OrchestrationCommand {
        OrchestrationCommand::CheckpointRevertUndo {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            checkpoint_id: checkpoint_id.clone(),
        }
    }

    fn started(&self, checkpoint_id: &CheckpointId) -> OrchestrationCommand {
        OrchestrationCommand::CheckpointRevertStarted {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            checkpoint_id: checkpoint_id.clone(),
            repositories: vec![recorded()],
            kept: vec![],
        }
    }

    fn settled(&self, checkpoint_id: &CheckpointId, result: RevertResult) -> OrchestrationCommand {
        OrchestrationCommand::CheckpointRevertSettled {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            checkpoint_id: checkpoint_id.clone(),
            result,
        }
    }

    fn revert(&mut self, checkpoint_id: &CheckpointId, files: &[&str]) {
        self.apply(self.request(checkpoint_id, "plan"));
        self.apply(self.started(checkpoint_id));
        self.apply(self.settled(checkpoint_id, finished(files)));
    }

    fn revert_of(&self, checkpoint_id: &CheckpointId) -> &FileRevert {
        self.checkpoint(checkpoint_id).revert.as_ref().unwrap()
    }

    fn checkpoint(&self, checkpoint_id: &CheckpointId) -> &Checkpoint {
        self.state
            .checkpoints
            .iter()
            .find(|checkpoint| checkpoint.id == *checkpoint_id)
            .unwrap()
    }
}

fn file(path: &str) -> CheckpointFile {
    CheckpointFile {
        path: path.into(),
        added_lines: 1,
        removed_lines: 0,
    }
}

fn recorded() -> RepositorySnapshot {
    RepositorySnapshot {
        path: String::new(),
        key: String::new(),
        before: "found".into(),
        after: "left".into(),
    }
}

fn finished(files: &[&str]) -> RevertResult {
    RevertResult::Finished {
        files: files.iter().map(|file| (*file).to_owned()).collect(),
        kept: vec![],
    }
}

#[test]
fn a_revert_is_recorded_carried_out_once_and_undone_once() {
    let mut thread = Thread::new();
    let turn = thread.turn(&["a.txt"]);
    let request = thread.request(&turn, "plan");
    let decision = thread.apply(request.clone());
    assert_eq!(
        decision.effects,
        [EffectIntent::RevertFiles {
            thread_id: thread.id.clone(),
            checkpoint_id: turn.clone()
        }]
    );
    assert!(matches!(
        decision.events[0].kind,
        DomainEventKind::CheckpointUpdated { .. }
    ));
    assert!(thread.state.is_reverting());
    assert_eq!(thread.apply(request.clone()), CommandDecision::default());
    let other = thread.request(&turn, "another plan");
    assert_eq!(thread.decide(&other), Err(CommandRejection::RevertInFlight));

    thread.apply(thread.started(&turn));
    let twice = thread.started(&turn);
    assert_eq!(
        thread.decide(&twice),
        Err(CommandRejection::RevertNotRunning)
    );
    thread.apply(thread.settled(&turn, finished(&["a.txt"])));
    assert_eq!(thread.revert_of(&turn).status, RevertStatus::Reverted);
    assert_eq!(thread.revert_of(&turn).repositories, [recorded()]);
    let late = thread.settled(&turn, finished(&["a.txt"]));
    assert_eq!(
        thread.decide(&late),
        Err(CommandRejection::RevertNotRunning)
    );
    assert_eq!(thread.apply(request), CommandDecision::default());
    assert_eq!(
        thread.decide(&other),
        Err(CommandRejection::AlreadyReverted)
    );

    let undo = thread.undo(&turn);
    assert_eq!(thread.apply(undo.clone()).effects.len(), 1);
    assert_eq!(thread.apply(undo.clone()), CommandDecision::default());
    thread.apply(thread.settled(&turn, finished(&["a.txt"])));
    assert_eq!(thread.revert_of(&turn).status, RevertStatus::Undone);
    assert_eq!(thread.apply(undo), CommandDecision::default());
    assert_eq!(thread.apply(thread.request(&turn, "plan")).effects.len(), 1);
}

#[test]
fn a_revert_waits_for_the_agent_and_the_agent_for_a_revert() {
    let mut thread = Thread::new();
    let turn = thread.turn(&["a.txt"]);
    let request = thread.request(&turn, "plan");

    let queued = thread.send();
    thread.apply(request);
    let preparing = OrchestrationCommand::ProviderTurnPreparing {
        command_id: CommandId::new(),
        thread_id: thread.id.clone(),
        run_id: queued.clone(),
    };
    assert_eq!(
        thread.decide(&preparing),
        Err(CommandRejection::RevertInFlight)
    );
    thread.apply(thread.started(&turn));
    thread.apply(thread.settled(&turn, finished(&["a.txt"])));

    thread.start(&queued);
    let undo = thread.undo(&turn);
    assert_eq!(thread.decide(&undo), Err(CommandRejection::AgentWorking));
    let next = thread.finish(&queued, &["b.txt"]);
    assert_eq!(
        thread.state.reverted_by(thread.checkpoint(&next)),
        None,
        "a turn after the revert is not part of it"
    );
    thread.apply(undo);
}

#[test]
fn a_commit_and_a_revert_never_overlap() {
    let mut thread = Thread::new();
    let turn = thread.turn(&["a.txt"]);
    let commit = |thread: &Thread| OrchestrationCommand::GitOperationRequest {
        command_id: CommandId::new(),
        thread_id: thread.id.clone(),
        operation_id: GitOperationId::new(),
        action: GitAction::Commit {
            message: "Save".into(),
            paths: vec![],
        },
        allow_default_branch: true,
    };
    let mut committing = Thread {
        id: thread.id.clone(),
        state: thread.state.clone(),
        now: thread.now,
    };
    committing.apply(commit(&committing));
    let request = committing.request(&turn, "plan");
    assert_eq!(
        committing.decide(&request),
        Err(CommandRejection::GitOperationInFlight)
    );
    thread.apply(thread.request(&turn, "plan"));
    let command = commit(&thread);
    assert_eq!(
        thread.decide(&command),
        Err(CommandRejection::RevertInFlight)
    );
}

#[test]
fn only_recorded_changes_can_be_taken_back() {
    let mut thread = Thread::new();
    let nothing = thread.turn(&[]);
    let request = thread.request(&nothing, "plan");
    assert_eq!(
        thread.decide(&request),
        Err(CommandRejection::NothingToRevert)
    );
    let undo = thread.undo(&nothing);
    assert_eq!(thread.decide(&undo), Err(CommandRejection::NothingToUndo));
    let missing = thread.request(&CheckpointId::new(), "plan");
    assert_eq!(
        thread.decide(&missing),
        Err(CommandRejection::CheckpointMissing)
    );
    let turn = thread.turn(&["a.txt"]);
    let elsewhere = OrchestrationCommand::CheckpointRevertRequest {
        command_id: CommandId::new(),
        thread_id: ThreadId::new(),
        checkpoint_id: turn.clone(),
        plan: "plan".into(),
    };
    assert_eq!(
        Orchestrator::decide(&ThreadState::default(), &elsewhere, thread.now),
        Err(CommandRejection::ThreadMissing)
    );
    thread.apply(OrchestrationCommand::ThreadArchive {
        command_id: CommandId::new(),
        thread_id: thread.id.clone(),
        archived: true,
    });
    let request = thread.request(&turn, "plan");
    assert_eq!(
        thread.decide(&request),
        Err(CommandRejection::ThreadArchived)
    );
}

#[test]
fn a_revert_covers_the_later_turns_and_they_come_back_in_order() {
    let mut thread = Thread::new();
    let first = thread.turn(&["a.txt"]);
    let second = thread.turn(&["a.txt"]);
    thread.revert(&second, &["a.txt"]);
    assert_eq!(
        thread.state.reverted_by(thread.checkpoint(&first)),
        None,
        "an earlier turn stays"
    );
    thread.revert(&first, &["a.txt"]);
    for turn in [&first, &second] {
        let by = thread.state.reverted_by(thread.checkpoint(turn)).unwrap();
        assert_eq!(by.id, first);
    }
    let inner = thread.undo(&second);
    assert_eq!(
        thread.decide(&inner),
        Err(CommandRejection::AlreadyReverted),
        "its files are not what it left while the outer one holds"
    );
    thread.apply(thread.undo(&first));
    thread.apply(thread.settled(&first, finished(&["a.txt"])));
    thread.apply(inner);
}
