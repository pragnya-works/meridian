#[cfg(test)]
mod tests;

use crate::Runtime;
use crate::actor::{RuntimeRequest, submit_command};
use crate::error::{RuntimeError, RuntimeResult};
use crate::input::AcceptedCommand;
use meridian_core::domain::{TurnItem, TurnItemStatus};
use meridian_core::ids::{CommandId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{
    CommandRejection, OrchestrationCommand, SubAgentMessageOutcome,
};
use meridian_provider::{
    ProviderCapabilities, ProviderError, ProviderRegistry, SteerDelivery, SubAgentMessage,
};
use meridian_store::Store;
use tokio::sync::mpsc;

impl Runtime {
    pub async fn stop_sub_agent(
        &self,
        thread_id: ThreadId,
        item_id: TurnItemId,
    ) -> RuntimeResult<AcceptedCommand> {
        let (can, launch) = self.sub_agent(&thread_id, &item_id).await?;
        if !ended(&launch) && !can.stop_sub_agents && !launch.stoppable() {
            return Err(RuntimeError::Agent(
                "This agent cannot stop one of its sub-agents. Stop the turn instead.".into(),
            ));
        }
        self.submit(OrchestrationCommand::SubAgentStop {
            command_id: CommandId::new(),
            thread_id,
            item_id,
        })
        .await
    }

    pub async fn message_sub_agent(
        &self,
        thread_id: ThreadId,
        item_id: TurnItemId,
        message_id: TurnItemId,
        text: String,
    ) -> RuntimeResult<AcceptedCommand> {
        let (can, launch) = self.sub_agent(&thread_id, &item_id).await?;
        if !ended(&launch) && !can.message_sub_agents && !launch.messageable() {
            return Err(RuntimeError::Agent(
                "This agent does not take messages for its sub-agents.".into(),
            ));
        }
        self.submit(OrchestrationCommand::SubAgentMessage {
            command_id: CommandId::new(),
            thread_id,
            item_id,
            message_id,
            text,
        })
        .await
    }

    async fn sub_agent(
        &self,
        thread_id: &ThreadId,
        item_id: &TurnItemId,
    ) -> RuntimeResult<(ProviderCapabilities, TurnItem)> {
        let state = self.store.load_thread(thread_id.clone()).await?;
        let mut items = state.turn_items.into_iter();
        let launch = items
            .find(|item| item.id == *item_id)
            .ok_or(CommandRejection::SubAgentMissing)?;
        let run_id = launch.run_id.as_ref();
        let run_id = run_id.ok_or(CommandRejection::SubAgentMissing)?;
        let driver = self.providers.driver_running(run_id);
        let driver = driver.ok_or(CommandRejection::SubAgentNotWorking)?;
        Ok((driver.descriptor().capabilities, launch))
    }
}

fn ended(launch: &TurnItem) -> bool {
    launch.launches_agent() && !launch.status.is_open()
}

pub(crate) struct Target {
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub launch: TurnItemId,
}

pub(crate) async fn stop(
    target: Target,
    store: &Store,
    providers: &ProviderRegistry,
    tx: mpsc::Sender<RuntimeRequest>,
) -> RuntimeResult<()> {
    let state = store.load_thread(target.thread_id.clone()).await?;
    let mut items = state.turn_items.iter();
    if !items.any(|item| item.id == target.launch && item.stop_requested()) {
        return Ok(());
    }
    let Some(driver) = providers.driver_running(&target.run_id) else {
        return Ok(());
    };
    let stopped = driver
        .stop_sub_agent(&target.thread_id, &target.run_id, &target.launch)
        .await;
    let error = match stopped {
        Ok(SteerDelivery::Accepted) => return Ok(()),
        Ok(SteerDelivery::Unavailable) => "Couldn’t stop this sub-agent.".to_owned(),
        Err(error) => format!("Couldn’t stop this sub-agent. {error}"),
    };
    let failed = OrchestrationCommand::SubAgentStopFailed {
        command_id: CommandId::new(),
        thread_id: target.thread_id,
        item_id: target.launch,
        error,
    };
    match submit_command(tx, failed).await {
        Err(RuntimeError::CommandRejected(CommandRejection::SubAgentNotWorking)) => Ok(()),
        result => result,
    }
}

pub(crate) async fn message(
    target: Target,
    message_id: TurnItemId,
    store: &Store,
    providers: &ProviderRegistry,
    tx: mpsc::Sender<RuntimeRequest>,
) -> RuntimeResult<()> {
    let state = store.load_thread(target.thread_id.clone()).await?;
    let mut items = state.turn_items.iter();
    let Some(item) =
        items.find(|item| item.id == message_id && item.status == TurnItemStatus::Streaming)
    else {
        return Ok(());
    };
    let Some(driver) = providers.driver_running(&target.run_id) else {
        return Ok(());
    };
    let message = SubAgentMessage {
        id: &message_id,
        text: item.text.as_deref().unwrap_or_default(),
    };
    let sent = driver
        .message_sub_agent(&target.thread_id, &target.run_id, &target.launch, message)
        .await;
    let outcome = match sent {
        Ok(SteerDelivery::Accepted) => SubAgentMessageOutcome::Delivered,
        Ok(SteerDelivery::Unavailable) => SubAgentMessageOutcome::Refused(
            "This sub-agent was not working when the message arrived.".to_owned(),
        ),
        Err(ProviderError::Unconfirmed(reason)) => SubAgentMessageOutcome::Unconfirmed(reason),
        Err(ProviderError::Runtime(reason)) => SubAgentMessageOutcome::Refused(reason),
        Err(error) => SubAgentMessageOutcome::Refused(error.to_string()),
    };
    submit_command(
        tx,
        OrchestrationCommand::SubAgentMessageSettled {
            command_id: CommandId::new(),
            thread_id: target.thread_id,
            item_id: message_id,
            outcome,
        },
    )
    .await
}
