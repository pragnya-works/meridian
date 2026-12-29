use chrono::{DateTime, Duration, TimeZone, Utc};
use meridian_core::domain::{
    AgentSession, CheckpointFile, ContextUsage, InteractionMode, ModelSelection, RuntimeMode,
    ThreadState,
};
use meridian_core::git::GitAction;
use meridian_core::ids::{
    CheckpointId, CommandId, GitOperationId, MessageId, ProjectId, RunId, ThreadId,
};
use meridian_core::orchestration::{
    CheckpointCapture, CommandDecision, CommandRejection, DomainEvent, ForkPoint,
    OrchestrationCommand, Orchestrator, RewindFiles, SteerOutcome, TerminalRunStatus,
};
use meridian_core::revert::{RevertResult, RevertStatus};

pub struct Thread {
    pub id: ThreadId,
    pub state: ThreadState,
    pub now: DateTime<Utc>,
    pub events: Vec<DomainEvent>,
}

impl Thread {
    pub fn new() -> Self {
        let mut thread = Self {
            id: ThreadId::new(),
            state: ThreadState::default(),
            now: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            events: vec![],
        };
        thread.apply(OrchestrationCommand::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: thread.id.clone(),
            project_id: ProjectId::new(),
            title: "Work".into(),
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

    pub fn decide(
        &mut self,
        command: &OrchestrationCommand,
    ) -> Result<CommandDecision, CommandRejection> {
        self.now += Duration::seconds(1);
        let decision = Orchestrator::decide(&self.state, command, self.now)?;
        for event in &decision.events {
            self.state.apply(event);
        }
        self.events.extend(decision.events.iter().cloned());
        Ok(decision)
    }

    pub fn apply(&mut self, command: OrchestrationCommand) -> CommandDecision {
        self.decide(&command).unwrap()
    }

    pub fn send_command(&self) -> OrchestrationCommand {
        OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            message_id: MessageId::new(),
            text: "go".into(),
            attachments: vec![],
            output_schema: None,
        }
    }

    pub fn send(&mut self) -> RunId {
        self.apply(self.send_command());
        self.state.runs.last().unwrap().id.clone()
    }

    pub fn start(&mut self, run_id: &RunId) {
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

    pub fn finish(&mut self, run_id: &RunId, files: &[&str]) {
        self.end(run_id);
        self.record(run_id, files);
    }

    pub fn end(&mut self, run_id: &RunId) {
        self.apply(OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            status: TerminalRunStatus::Completed,
            error: None,
        });
    }

    pub fn record(&mut self, run_id: &RunId, files: &[&str]) {
        self.apply(OrchestrationCommand::CheckpointCaptured {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            capture: CheckpointCapture {
                commit_id: Some("after".into()),
                parent_commit_id: Some("before".into()),
                files: files
                    .iter()
                    .map(|path| CheckpointFile {
                        path: (*path).into(),
                        added_lines: 1,
                        removed_lines: 0,
                    })
                    .collect(),
                ..CheckpointCapture::default()
            },
        });
    }

    pub fn turn(&mut self, files: &[&str]) -> RunId {
        let run_id = self.send();
        self.start(&run_id);
        self.finish(&run_id, files);
        run_id
    }

    pub fn steer(&mut self, target: &RunId) -> RunId {
        self.apply(OrchestrationCommand::MessageSteer {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            message_id: MessageId::new(),
            text: "also".into(),
            attachments: vec![],
            target_run_id: target.clone(),
        });
        let run_id = self.state.runs.last().unwrap().id.clone();
        self.apply(OrchestrationCommand::ProviderSteerStarted {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            target_run_id: target.clone(),
        });
        self.apply(OrchestrationCommand::ProviderSteerSettled {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            target_run_id: target.clone(),
            outcome: SteerOutcome::Delivered,
        });
        run_id
    }

    pub fn cancel(&mut self, run_id: &RunId) {
        self.apply(OrchestrationCommand::RunCancelQueued {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
        });
    }

    pub fn bind_command(&self, run_id: &RunId) -> OrchestrationCommand {
        OrchestrationCommand::ProviderSessionBound {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            session: AgentSession {
                turn_id: None,
                before: None,
                provider_instance_id: "agent".into(),
                session_id: "session".into(),
                cwd: "/work".into(),
                run_id: run_id.clone(),
            },
        }
    }

    pub fn bind(&mut self, run_id: &RunId) {
        self.apply(self.bind_command(run_id));
        self.apply(OrchestrationCommand::ProviderContextUsage {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            provider_instance_id: "agent".into(),
            usage: ContextUsage::new(10, Some(100)),
        });
    }

    pub fn rewind_command(
        &self,
        run_id: &RunId,
        files: Option<RewindFiles>,
    ) -> OrchestrationCommand {
        OrchestrationCommand::ThreadRewind {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            run_id: run_id.clone(),
            files,
        }
    }

    pub fn rewind(&mut self, run_id: &RunId) -> CommandDecision {
        self.apply(self.rewind_command(run_id, None))
    }

    pub fn undo_command(&self) -> OrchestrationCommand {
        OrchestrationCommand::ThreadRewindUndo {
            rewind_id: self
                .state
                .thread
                .as_ref()
                .unwrap()
                .rewind
                .as_ref()
                .map_or_else(CommandId::new, |rewind| rewind.id.clone()),
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
        }
    }

    pub fn undo_rewind(&mut self) -> CommandDecision {
        self.apply(self.undo_command())
    }

    pub fn request_revert(&mut self, checkpoint_id: &CheckpointId) {
        self.apply(OrchestrationCommand::CheckpointRevertRequest {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            checkpoint_id: checkpoint_id.clone(),
            plan: "plan".into(),
        });
    }

    pub fn finished(files: &[&str]) -> RevertResult {
        RevertResult::Finished {
            files: files.iter().map(|file| (*file).to_owned()).collect(),
            kept: vec![],
        }
    }

    pub fn settle(
        &mut self,
        checkpoint_id: &CheckpointId,
        result: RevertResult,
    ) -> CommandDecision {
        self.apply(OrchestrationCommand::CheckpointRevertSettled {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            checkpoint_id: checkpoint_id.clone(),
            result,
        })
    }

    pub fn revert_status(&self, checkpoint_id: &CheckpointId) -> Option<RevertStatus> {
        self.state
            .every_checkpoint()
            .find(|checkpoint| checkpoint.id == *checkpoint_id)
            .and_then(|checkpoint| checkpoint.revert.as_ref())
            .map(|revert| revert.status)
    }

    pub fn commit_in_flight(&mut self) {
        self.apply(OrchestrationCommand::GitOperationRequest {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            operation_id: GitOperationId::new(),
            action: GitAction::Commit {
                message: "save".into(),
                paths: vec![],
            },
            allow_default_branch: true,
        });
    }

    pub fn archive(&mut self) {
        self.apply(OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            archived: true,
        });
    }

    pub fn title_generated_through(&mut self, revision: u32) {
        let thread = self.state.thread.as_mut().unwrap();
        thread.title_state.scheduled_revision = revision;
        thread.title_state.generated_revision = revision;
    }

    pub fn branch(&mut self, point: ForkPoint) -> Thread {
        let fork_id = ThreadId::new();
        let command = OrchestrationCommand::ThreadFork {
            command_id: CommandId::new(),
            thread_id: self.id.clone(),
            fork_id: fork_id.clone(),
            point,
        };
        self.now += Duration::seconds(1);
        let decision = Orchestrator::decide(&self.state, &command, self.now).unwrap();
        let mut state = ThreadState::default();
        for event in &decision.events {
            state.apply(event);
        }
        let inherited = decision.inherited;
        state.runs = inherited.runs;
        state.messages = inherited
            .messages
            .into_iter()
            .map(|copied| copied.message)
            .collect();
        state.turn_items = inherited.turn_items;
        state.runtime_requests = inherited.runtime_requests;
        state.checkpoints = inherited.checkpoints;
        Thread {
            id: fork_id,
            state,
            now: self.now,
            events: vec![],
        }
    }
}
