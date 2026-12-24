use super::OutboxWorker;
use crate::actor::submit_command;
use crate::error::{RuntimeError, RuntimeResult};
use meridian_core::domain::RunStatus;
use meridian_core::ids::{CommandId, MessageId, RunId, ThreadId};
use meridian_core::orchestration::{CommandRejection, OrchestrationCommand, SteerOutcome};
use meridian_provider::SteerDelivery;

impl OutboxWorker {
    pub(super) async fn steer_provider_turn(
        self,
        thread_id: ThreadId,
        run_id: RunId,
        target_run_id: RunId,
        message_id: MessageId,
    ) -> RuntimeResult<()> {
        let OutboxWorker {
            store,
            providers,
            tx,
            attachment_cache,
            ..
        } = self;
        let state = store.load_thread(thread_id.clone()).await?;
        let run = state
            .runs
            .iter()
            .find(|run| run.id == run_id)
            .ok_or(RuntimeError::RunMissing)?;
        if run.status.is_terminal() {
            return Ok(());
        }
        let outcome = if run.status == RunStatus::Steering {
            SteerOutcome::Failed(
                "Meridian restarted before confirming that the agent received this message.".into(),
            )
        } else {
            let thread = state.thread.ok_or(RuntimeError::ProjectMissing)?;
            let message = state
                .messages
                .iter()
                .find(|message| message.id == message_id)
                .ok_or(RuntimeError::MessageMissing)?;
            let provider = match providers
                .driver_for_turn(&target_run_id, &thread.model_selection.provider_instance_id)
            {
                Ok(provider) => provider,
                Err(meridian_provider::ProviderError::NotRegistered(_)) => {
                    return submit_command(
                        tx,
                        OrchestrationCommand::ProviderSteerSettled {
                            command_id: CommandId::new(),
                            thread_id,
                            run_id,
                            target_run_id,
                            outcome: SteerOutcome::Failed(
                                "The agent is no longer running this turn.".into(),
                            ),
                        },
                    )
                    .await;
                }
                Err(error) => return Err(error.into()),
            };
            if !provider.descriptor().capabilities.steer {
                return Ok(());
            }
            let attachments = attachment_cache.materialize(&store, message).await;
            let Ok(attachments) = attachments else {
                return Ok(());
            };
            match submit_command(
                tx.clone(),
                OrchestrationCommand::ProviderSteerStarted {
                    command_id: CommandId::new(),
                    thread_id: thread_id.clone(),
                    run_id: run_id.clone(),
                    target_run_id: target_run_id.clone(),
                },
            )
            .await
            {
                Err(RuntimeError::CommandRejected(
                    CommandRejection::RunNotQueued | CommandRejection::RunNotSteerable,
                )) => return Ok(()),
                result => result?,
            }
            let message = store
                .load_thread(thread_id.clone())
                .await?
                .messages
                .into_iter()
                .find(|message| message.id == message_id)
                .ok_or(RuntimeError::MessageMissing)?;
            match provider
                .steer_turn(&thread_id, &target_run_id, &message, &attachments)
                .await
            {
                Ok(SteerDelivery::Accepted) => SteerOutcome::Delivered,
                Ok(SteerDelivery::Unavailable) => SteerOutcome::Queue,
                Err(error) => SteerOutcome::Failed(error.to_string()),
            }
        };
        submit_command(
            tx,
            OrchestrationCommand::ProviderSteerSettled {
                command_id: CommandId::new(),
                thread_id,
                run_id,
                target_run_id,
                outcome,
            },
        )
        .await
    }
}
