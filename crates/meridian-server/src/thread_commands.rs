use super::Runtime;
use super::attachments::AttachmentUpload;
use super::error::{RuntimeError, RuntimeResult};
use super::input::{AcceptedCommand, CreateThreadInput, DispatchMessageInput, UpdateThreadInput};
use chrono::{DateTime, Utc};
use meridian_core::domain::PermissionDecision;
use meridian_core::ids::{CommandId, RunId, RuntimeRequestId, ThreadId};
use meridian_core::orchestration::{ForkPoint, OrchestrationCommand, RewindFiles};
use meridian_core::user_input::Answers;

impl Runtime {
    pub async fn create_thread_with_attachments(
        &self,
        input: CreateThreadInput,
        uploads: Vec<AttachmentUpload>,
    ) -> RuntimeResult<AcceptedCommand> {
        if input
            .initial_message
            .as_ref()
            .is_some_and(|message| !message.attachments.is_empty())
        {
            return Err(RuntimeError::Attachment(
                "Send attachment bytes, not attachment metadata.".into(),
            ));
        }
        self.submit_uploads(
            OrchestrationCommand::ThreadCreate {
                command_id: CommandId::new(),
                thread_id: input.thread_id,
                project_id: input.project_id,
                title: input.title,
                model_selection: input.model_selection,
                runtime_mode: input.runtime_mode,
                interaction_mode: input.interaction_mode,
                branch: input.branch,
                worktree_path: input.worktree_path,
                worktree_isolation: input.worktree_isolation,
                initial_message: input.initial_message,
            },
            uploads,
        )
        .await
    }

    pub async fn update_thread(&self, input: UpdateThreadInput) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::ThreadUpdate {
            command_id: CommandId::new(),
            thread_id: input.thread_id,
            title: input.title,
            model_selection: input.model_selection,
            runtime_mode: input.runtime_mode,
            interaction_mode: input.interaction_mode,
            worktree_isolation: input.worktree_isolation,
            branch: None,
            worktree_path: None,
        })
        .await
    }

    pub async fn set_thread_archived(
        &self,
        thread_id: ThreadId,
        archived: bool,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id,
            archived,
        })
        .await
    }

    pub async fn fork_thread(
        &self,
        thread_id: ThreadId,
        fork_id: ThreadId,
        point: ForkPoint,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::ThreadFork {
            command_id: CommandId::new(),
            thread_id,
            fork_id,
            point,
        })
        .await
    }

    pub async fn rewind_thread(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
        files: Option<RewindFiles>,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::ThreadRewind {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            files,
        })
        .await
    }

    pub async fn undo_rewind(
        &self,
        thread_id: ThreadId,
        rewind_id: CommandId,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::ThreadRewindUndo {
            rewind_id,
            command_id: CommandId::new(),
            thread_id,
        })
        .await
    }

    pub async fn delete_thread(&self, thread_id: ThreadId) -> RuntimeResult<AcceptedCommand> {
        let accepted = self
            .submit(OrchestrationCommand::ThreadDelete {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                archived_before: None,
            })
            .await?;
        self.terminal.close(&thread_id);
        Ok(accepted)
    }

    pub async fn delete_expired_archives(&self, now: DateTime<Utc>) -> RuntimeResult<usize> {
        self.retention.sweep(now).await
    }

    pub async fn expire_snapshots(&self, now: DateTime<Utc>) -> RuntimeResult<()> {
        self.retention.expire_snapshots(now).await
    }

    pub async fn dispatch_message(
        &self,
        input: DispatchMessageInput,
    ) -> RuntimeResult<AcceptedCommand> {
        self.dispatch_message_with_attachments(input, None, vec![])
            .await
    }

    pub async fn dispatch_message_with_attachments(
        &self,
        input: DispatchMessageInput,
        target_run_id: Option<RunId>,
        uploads: Vec<AttachmentUpload>,
    ) -> RuntimeResult<AcceptedCommand> {
        let command = if let Some(target_run_id) = target_run_id {
            OrchestrationCommand::MessageSteer {
                command_id: CommandId::new(),
                thread_id: input.thread_id,
                message_id: input.message_id,
                text: input.text,
                attachments: vec![],
                target_run_id,
            }
        } else {
            OrchestrationCommand::MessageDispatch {
                command_id: CommandId::new(),
                thread_id: input.thread_id,
                message_id: input.message_id,
                text: input.text,
                attachments: vec![],
                output_schema: None,
            }
        };
        self.submit_uploads(command, uploads).await
    }

    pub async fn steer_message(
        &self,
        input: DispatchMessageInput,
        target_run_id: RunId,
    ) -> RuntimeResult<AcceptedCommand> {
        self.dispatch_message_with_attachments(input, Some(target_run_id), vec![])
            .await
    }

    pub async fn resolve_permission(
        &self,
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        decision: PermissionDecision,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::PermissionResolve {
            command_id: CommandId::new(),
            thread_id,
            request_id,
            decision,
        })
        .await
    }

    pub async fn resolve_user_input(
        &self,
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        answers: Option<Answers>,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::UserInputResolve {
            command_id: CommandId::new(),
            thread_id,
            request_id,
            answers,
        })
        .await
    }

    pub async fn interrupt_run(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::RunInterrupt {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            reason: Some("user requested interruption".to_owned()),
        })
        .await
    }

    pub async fn cancel_queued_run(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::RunCancelQueued {
            command_id: CommandId::new(),
            thread_id,
            run_id,
        })
        .await
    }

    pub async fn resume_queue(&self, thread_id: ThreadId) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::QueueResume {
            command_id: CommandId::new(),
            thread_id,
        })
        .await
    }

    pub async fn steer_queued_run(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
        target_run_id: RunId,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::RunSteerQueued {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            target_run_id,
        })
        .await
    }

    pub async fn edit_queued_run(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
        text: String,
    ) -> RuntimeResult<AcceptedCommand> {
        self.submit(OrchestrationCommand::RunEditQueued {
            command_id: CommandId::new(),
            thread_id,
            run_id,
            text,
        })
        .await
    }
}
