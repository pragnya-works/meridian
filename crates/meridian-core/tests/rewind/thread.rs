use super::harness::Thread;
use chrono::Duration;
use meridian_core::domain::{AgentSession, ContextUsage, ThreadState};
use meridian_core::git::GitAction;
use meridian_core::ids::{CheckpointId, CommandId, GitOperationId, MessageId, RunId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, ForkPoint, OrchestrationCommand, Orchestrator, RewindFiles, SteerOutcome,
};
use meridian_core::revert::{RevertResult, RevertStatus};

impl Thread {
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
