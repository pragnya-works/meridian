use chrono::{DateTime, Duration, TimeZone, Utc};
use meridian_core::domain::{
    CheckpointFile, InteractionMode, ModelSelection, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CheckpointId, CommandId, MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::{
    CheckpointCapture, CommandDecision, CommandRejection, DomainEvent, OrchestrationCommand,
    Orchestrator, TerminalRunStatus,
};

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

    pub fn finish(&mut self, run_id: &RunId, files: &[&str]) -> CheckpointId {
        self.end(run_id);
        self.record(run_id, files);
        self.last_checkpoint()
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

    pub fn last_checkpoint(&self) -> CheckpointId {
        self.state.checkpoints.last().unwrap().id.clone()
    }
}
