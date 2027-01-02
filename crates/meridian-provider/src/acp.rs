mod child_control;
mod children;
mod config;
mod files;
mod grok;
mod isolated;
mod launch;
mod opencode;
mod process;
mod prompting;
mod reopen;
mod settings;
mod subagents;
mod tool_calls;
mod turn;
mod wire;

use crate::ProviderError;
use crate::continuity::{Holds, SessionMemory};
use crate::driver::{
    ModelOption, ProviderCapabilities, ProviderChanges, ProviderDescriptor, ProviderDriver,
    SteerDelivery, SubAgentMessage,
};
use crate::event::ProviderEvent;
use crate::request::{IsolatedPrompt, ProviderAttachment, ProviderTurnRequest, turn_cwd};
use crate::slots::Slots;
use async_trait::async_trait;
use child_control::ChildRequest;
use children::Announced;
use config::{Catalog, Discovery, LiveConfig};
use grok::Grok;
use launch::{FixedModel, LaunchProfile, failure};
use meridian_acp::{AcpClient, AcpClientEvent, StderrTail};
use meridian_core::domain::Message;
use meridian_core::ids::{RunId, ThreadId, TurnItemId};
use process::AgentProcess;
use prompting::prompt_blocks;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::{Mutex, mpsc, oneshot, watch};

const STEER_METHOD: &str = "_session/steering";
const STEER_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct AcpProviderConfig {
    pub instance_id: String,
    pub display_name: String,
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub mcp_servers: Value,
}

pub struct AcpProvider {
    instance_id: String,
    profile: RwLock<Arc<LaunchProfile>>,
    sessions: Slots<Arc<AcpSession>>,
}

type TurnSink = Arc<std::sync::Mutex<Option<mpsc::UnboundedSender<AcpClientEvent>>>>;

struct AcpSession {
    profile: Arc<LaunchProfile>,
    cwd: String,
    client: AcpClient,
    session_id: String,
    agent_name: String,
    opencode: bool,
    grok: Option<Arc<Grok>>,
    images: bool,
    memory: SessionMemory,
    mcp_servers: Value,
    native_steering: bool,
    turn_lock: Mutex<()>,
    sink: TurnSink,
    active: std::sync::Mutex<Option<ActiveTurn>>,
    child: Mutex<AgentProcess>,
    stderr: StderrTail,
    live: Arc<LiveConfig>,
    settings: Mutex<SessionSettings>,
    children: std::sync::Mutex<HashMap<String, Announced>>,
}

struct ActiveTurn {
    run_id: RunId,
    cancel: watch::Sender<bool>,
    steer: mpsc::UnboundedSender<Steer>,
    children: mpsc::UnboundedSender<ChildRequest>,
}

struct Steer {
    prompt: Value,
    reply: oneshot::Sender<Result<SteerDelivery, ProviderError>>,
}

#[derive(Default)]
struct SessionSettings {
    default_mode: Option<String>,
    default_model: Option<String>,
    default_effort: Option<String>,
    mode_chosen: bool,
    model_chosen: bool,
    effort_chosen: bool,
}

impl AcpSession {
    fn meta(&self, base: Value) -> Value {
        match self.grok {
            Some(_) => grok::session_meta(base),
            None => base,
        }
    }

    fn failure(&self, context: &str, error: impl std::fmt::Display) -> ProviderError {
        failure(&self.agent_name, &self.stderr, context, error)
    }

    fn discovery(&self) -> Discovery {
        self.live.get(&self.session_id)
    }

    async fn shut_down(&self) -> std::io::Result<()> {
        let closes = self.grok.as_ref().is_some_and(|grok| grok.closes_sessions);
        if closes && self.client.close_reason().is_none() {
            let params = json!({ "sessionId": self.session_id });
            if let Err(error) = grok::call(&self.client, "session/close", params).await {
                tracing::warn!(%error, "Grok did not close its session");
            }
        }
        self.child.lock().await.kill().await
    }
}

impl Drop for AcpSession {
    fn drop(&mut self) {
        let closes = self.grok.as_ref().is_some_and(|grok| grok.closes_sessions);
        if !closes || self.child.get_mut().is_gone() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut child = std::mem::replace(self.child.get_mut(), AgentProcess::gone());
        let client = self.client.clone();
        let session_id = std::mem::take(&mut self.session_id);
        runtime.spawn(async move {
            let params = json!({ "sessionId": session_id });
            if !session_id.is_empty()
                && let Err(error) = grok::call(&client, "session/close", params).await
            {
                tracing::warn!(%error, "Grok did not close its session");
            }
            let _ = child.kill().await;
        });
    }
}

struct TurnGuard(Arc<AcpSession>);

impl Drop for TurnGuard {
    fn drop(&mut self) {
        if let Ok(mut sink) = self.0.sink.lock() {
            *sink = None;
        }
        if let Ok(mut active) = self.0.active.lock() {
            *active = None;
        }
    }
}

impl AcpProvider {
    pub fn new(config: AcpProviderConfig) -> Self {
        Self {
            instance_id: config.instance_id.clone(),
            profile: RwLock::new(Arc::new(LaunchProfile {
                config,
                catalog: std::sync::Mutex::default(),
                discovery: Mutex::new(()),
                changes: Arc::default(),
                fixed_model: None,
            })),
            sessions: Slots::default(),
        }
    }

    pub fn with_fixed_model(
        mut self,
        id: &str,
        name: &str,
        discover_reasoning: bool,
        resource: impl Send + Sync + 'static,
    ) -> Self {
        let profile = Arc::get_mut(self.profile.get_mut().expect("ACP profile lock poisoned"))
            .expect("unshared launch profile");
        profile.fixed_model = Some(FixedModel {
            model: ModelOption {
                id: id.into(),
                name: name.into(),
                is_default: true,
                ..ModelOption::default()
            },
            discover_reasoning,
            _resource: Box::new(resource),
        });
        self
    }

    pub fn replace_fixed_model(&self, updated: Self) {
        let mut updated = updated
            .profile
            .into_inner()
            .expect("ACP profile lock poisoned");
        let mut current = self.profile.write().expect("ACP profile lock poisoned");
        assert_eq!(self.instance_id, updated.config.instance_id);
        assert!(current.fixed_model.is_some() && updated.fixed_model.is_some());
        Arc::get_mut(&mut updated)
            .expect("unshared launch profile")
            .changes = current.changes.clone();
        *current = updated;
    }

    fn profile(&self) -> Arc<LaunchProfile> {
        self.profile
            .read()
            .expect("ACP profile lock poisoned")
            .clone()
    }

    async fn session_for(
        &self,
        request: &ProviderTurnRequest,
    ) -> Result<Arc<AcpSession>, ProviderError> {
        let key = request.thread.id.clone();
        let cwd = turn_cwd(request);
        let mut current = self.sessions.open(&key).await;
        let profile = self.profile();
        let fork = request.conversation.fork.as_ref();
        let mut resume = request
            .conversation
            .session_id
            .clone()
            .filter(|_| fork.is_none())
            .map(|id| (id, Holds::Reopened));
        if let Some(session) = current.as_ref() {
            let same_profile = Arc::ptr_eq(&session.profile, &profile);
            let same_cwd = session.cwd == cwd;
            if fork.is_none() && same_profile && same_cwd && session.client.close_reason().is_none()
            {
                return Ok(session.clone());
            }
            let _turn = session.turn_lock.lock().await;
            let _ = session.shut_down().await;
            if same_cwd && fork.is_none() {
                resume = Some((session.session_id.clone(), session.memory.reopened()));
            }
        }
        let servers = profile.mcp_servers(&request.tool_servers);
        let session = Arc::new(profile.open_session(cwd, servers, resume, fork).await?);
        *current = Some(session.clone());
        Ok(session)
    }
}

#[async_trait]
impl ProviderDriver for AcpProvider {
    fn instance_id(&self) -> &str {
        &self.instance_id
    }

    fn descriptor(&self) -> ProviderDescriptor {
        let profile = self.profile();
        let catalog = profile.catalog();
        ProviderDescriptor {
            instance_id: self.instance_id.clone(),
            display_name: profile.config.display_name.clone(),
            driver: "acp".to_owned(),
            capabilities: ProviderCapabilities {
                interrupt: true,
                steer: true,
                stop_sub_agents: false,
                message_sub_agents: false,
                approvals: true,
                plan_mode: catalog.plan_mode().is_some(),
                model_selection: profile.fixed_model.is_some() || !catalog.models.is_empty(),
                reasoning: true,
                reasoning_effort: catalog.reasoning.is_some(),
                isolated_prompts: catalog.plan_mode().is_some(),
            },
        }
    }

    fn watch_changes(&self, changes: ProviderChanges) {
        *self
            .profile()
            .changes
            .lock()
            .expect("ACP changes mutex poisoned") = Some(changes);
    }

    async fn list_models(&self, cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        self.profile().list_models(cwd).await
    }

    async fn models_for_selection(
        &self,
        cwd: &str,
        model: &str,
    ) -> Result<Vec<ModelOption>, ProviderError> {
        let profile = self.profile();
        if let Some(fixed) = &profile.fixed_model {
            return if fixed.model.id == model {
                profile.list_models(cwd).await
            } else {
                Err(ProviderError::Runtime(
                    "This agent has one configured model.".into(),
                ))
            };
        }
        Ok(Catalog::of(&profile.probe(cwd, Some(model)).await?).options())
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
        attachments: &[ProviderAttachment],
    ) -> Result<SteerDelivery, ProviderError> {
        let Some(session) = self.sessions.get(thread_id).await else {
            return Ok(SteerDelivery::Unavailable);
        };
        let Some(steer) = session
            .active
            .lock()
            .expect("ACP turn mutex poisoned")
            .as_ref()
            .filter(|active| {
                active.run_id == *run_id && !*active.cancel.borrow() && !active.steer.is_closed()
            })
            .map(|active| active.steer.clone())
        else {
            return Ok(SteerDelivery::Unavailable);
        };
        let (prompt, _) = prompt_blocks(&session, &message.text, attachments).await?;
        let (reply, delivery) = oneshot::channel();
        if steer.send(Steer { prompt, reply }).is_err() {
            return Ok(SteerDelivery::Unavailable);
        }
        delivery.await.unwrap_or(Ok(SteerDelivery::Unavailable))
    }

    async fn interrupt_turn(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<(), ProviderError> {
        let Some(session) = self.sessions.get(&thread_id).await else {
            return Ok(());
        };
        if let Some(active) = session
            .active
            .lock()
            .expect("ACP turn mutex poisoned")
            .as_ref()
            .filter(|active| active.run_id == run_id && !active.cancel.is_closed())
        {
            active.cancel.send_replace(true);
        } else {
            return Ok(());
        }
        session
            .client
            .cancel(&session.session_id)
            .await
            .map_err(|error| session.failure("session/cancel failed", error))
    }

    async fn stop_sub_agent(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        let launch = launch.clone();
        self.ask_of_child(thread_id, run_id, |_, reply| {
            std::future::ready(Ok(ChildRequest::Stop { launch, reply }))
        })
        .await
    }

    async fn message_sub_agent(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        launch: &TurnItemId,
        message: SubAgentMessage<'_>,
    ) -> Result<SteerDelivery, ProviderError> {
        let launch = launch.clone();
        let text = message.text.to_owned();
        self.ask_of_child(thread_id, run_id, |session, reply| async move {
            let (prompt, _) = prompt_blocks(&session, &text, &[]).await?;
            Ok(ChildRequest::Message {
                launch,
                prompt,
                reply,
            })
        })
        .await
    }

    async fn close_thread(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        if let Some(session) = self.sessions.remove(&thread_id).await
            && let Err(error) = session.shut_down().await
        {
            tracing::warn!(%error, "failed to kill ACP child process");
        }
        Ok(())
    }
}
