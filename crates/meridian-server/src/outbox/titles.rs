use crate::actor::{RuntimeRequest, submit_command};
use crate::error::{RuntimeError, RuntimeResult};
use meridian_core::ids::{CommandId, ThreadId};
use meridian_core::orchestration::{CommandRejection, OrchestrationCommand};
use meridian_core::title::{title_context, title_generation_due, title_prompt};
use meridian_provider::{IsolatedPrompt, OutputLimit, ProviderRegistry};
use meridian_store::Store;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc};

static TITLE_GENERATION_SLOTS: Semaphore = Semaphore::const_new(2);
const TITLE_PROVIDER_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) async fn execute_title_generation(
    thread_id: ThreadId,
    revision: u32,
    store: Store,
    providers: Arc<ProviderRegistry>,
    tx: mpsc::Sender<RuntimeRequest>,
) -> RuntimeResult<()> {
    let state = store.load_thread(thread_id.clone()).await?;
    if !title_generation_due(&state, revision) {
        return Ok(());
    }
    let Some(thread) = state.thread.clone() else {
        return Ok(());
    };
    let provider_instance_id = thread.model_selection.provider_instance_id.clone();
    let provider = match providers.get(&provider_instance_id) {
        Ok(provider) => provider,
        Err(meridian_provider::ProviderError::NotRegistered(_)) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !provider.descriptor().capabilities.isolated_prompts {
        return Ok(());
    }

    let _slot = TITLE_GENERATION_SLOTS
        .acquire()
        .await
        .map_err(|_| RuntimeError::WorkerStopped)?;
    let state = store.load_thread(thread_id.clone()).await?;
    if !title_generation_due(&state, revision) {
        return Ok(());
    }
    let Some(thread) = state.thread.clone() else {
        return Ok(());
    };
    if thread.model_selection.provider_instance_id != provider_instance_id {
        return Ok(());
    }
    let context = title_context(&state);
    if context.trim().is_empty() {
        return Ok(());
    }
    let summarized = state.messages.iter().map(|message| message.id.clone());
    let summarized = summarized.collect::<Vec<_>>();
    let request = IsolatedPrompt {
        thread,
        prompt: title_prompt(&context),
        limit: OutputLimit::Line,
    };
    let mut attempt = 0;
    let generated = loop {
        attempt += 1;
        match tokio::time::timeout(
            TITLE_PROVIDER_TIMEOUT,
            provider.answer_isolated_prompt(request.clone()),
        )
        .await
        {
            Ok(Ok(generated)) => break generated,
            Ok(Err(_)) if attempt == 1 => {}
            Ok(Err(error)) => return Err(error.into()),
            Err(_) => {
                return Err(meridian_provider::ProviderError::Runtime(
                    "title generation timed out after 30 seconds".to_owned(),
                )
                .into());
            }
        }
    };
    let Some(title) = generated else {
        return Ok(());
    };
    let latest = store.load_thread(thread_id.clone()).await?;
    let kept = latest.messages.iter().map(|message| &message.id);
    let kept = kept.collect::<std::collections::HashSet<_>>();
    if !summarized.iter().all(|message| kept.contains(message)) {
        return Ok(());
    }
    match submit_command(
        tx,
        OrchestrationCommand::ThreadTitleGenerated {
            command_id: CommandId::new(),
            thread_id,
            revision,
            title,
        },
    )
    .await
    {
        Err(RuntimeError::CommandRejected(CommandRejection::ThreadMissing)) => Ok(()),
        result => result,
    }
}
