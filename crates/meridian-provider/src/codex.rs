mod app_server;
mod isolated;
mod items;
mod models;
mod requests;
mod router;
mod servers;
mod stream;
mod subagents;
mod thread;
mod turn;

use crate::ProviderError;
use crate::driver::{
    ModelOption, ProviderCapabilities, ProviderDescriptor, ProviderDriver, SteerDelivery,
    SubAgentMessage,
};
use crate::event::ProviderEvent;
use crate::request::{IsolatedPrompt, ProviderTurnRequest};
use crate::slots::Slots;
use app_server::AppServer;
use async_trait::async_trait;
use meridian_core::domain::Message;
use meridian_core::ids::{RunId, ThreadId, TurnItemId};
use serde_json::json;
use std::sync::Arc;
use thread::CodexThread;
use tokio::sync::{Mutex, mpsc};
use turn::turn_input;

#[derive(Clone, Debug)]
pub struct CodexConfig {
    pub instance_id: String,
    pub display_name: String,
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

pub struct CodexProvider {
    config: CodexConfig,
    server: Mutex<Option<Arc<AppServer>>>,
    threads: Slots<Arc<CodexThread>>,
    models: std::sync::Mutex<Option<Vec<ModelOption>>>,
}

impl CodexProvider {
    pub fn new(config: CodexConfig) -> Self {
        Self {
            config,
            server: Mutex::new(None),
            threads: Slots::default(),
            models: std::sync::Mutex::new(None),
        }
    }
}

#[async_trait]
impl ProviderDriver for CodexProvider {
    fn instance_id(&self) -> &str {
        &self.config.instance_id
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: self.config.instance_id.clone(),
            display_name: self.config.display_name.clone(),
            driver: "codex".to_owned(),
            capabilities: ProviderCapabilities {
                interrupt: true,
                steer: true,
                stop_sub_agents: true,
                message_sub_agents: true,
                approvals: true,
                plan_mode: true,
                model_selection: true,
                reasoning: true,
                reasoning_effort: true,
                isolated_prompts: true,
            },
        }
    }

    async fn list_models(&self, _cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        self.page_models(_cwd).await
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        self.run_turn(request, events).await
    }

    async fn answer_isolated_prompt(
        &self,
        request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        self.run_isolated_prompt(request).await
    }

    async fn steer_turn(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        message: &Message,
        attachments: &[crate::request::ProviderAttachment],
    ) -> Result<SteerDelivery, ProviderError> {
        let Some(thread) = self.threads.get(thread_id).await else {
            return Ok(SteerDelivery::Unavailable);
        };
        let input = turn_input(message, attachments);
        thread.tell(run_id, message.id.as_str(), input).await
    }

    async fn interrupt_turn(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<(), ProviderError> {
        let Some(thread) = self.threads.get(&thread_id).await else {
            return Ok(());
        };
        let (turn_id, sub_agents) = {
            let active = thread.active.lock().expect("codex turn mutex poisoned");
            let Some(active) = active.as_ref().filter(|active| active.run_id == run_id) else {
                return Ok(());
            };
            active.cancel()
        };
        for (sub_agent, turn_id) in sub_agents {
            thread.server.interrupt(sub_agent, turn_id);
        }
        if let Some(turn_id) = turn_id {
            thread
                .server
                .client
                .request(
                    "turn/interrupt",
                    json!({ "threadId": thread.codex_id, "turnId": turn_id }),
                )
                .await
                .map_err(|error| thread.server.failure("turn/interrupt failed", error))?;
        }
        Ok(())
    }

    async fn stop_sub_agent(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        self.stop_worker(thread_id, run_id, launch).await
    }

    async fn message_sub_agent(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
        message: SubAgentMessage<'_>,
    ) -> Result<SteerDelivery, ProviderError> {
        self.message_worker(thread_id, run_id, launch, message)
            .await
    }

    async fn close_thread(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        if let Some(thread) = self.threads.remove(&thread_id).await
            && !thread.server.closed()
        {
            thread.server.router.forget(&thread.codex_id);
            for method in ["thread/backgroundTerminals/clean", "thread/unsubscribe"] {
                let released = json!({ "threadId": thread.codex_id });
                if let Err(error) = thread.server.client.request(method, released).await {
                    tracing::debug!(%error, method, "codex thread release failed");
                }
            }
        }
        let mut running = self.server.lock().await;
        if self.threads.is_empty()
            && let Some(server) = running.take()
            && let Err(error) = server.child.lock().await.kill().await
        {
            tracing::warn!(%error, "failed to stop codex app-server");
        }
        Ok(())
    }
}
