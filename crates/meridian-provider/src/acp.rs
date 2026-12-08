//! ACP v1 provider adapter.
//!
//! One agent process and ACP session is kept per Meridian thread. A pump task
//! owns the agent's event stream for the life of the process and routes it to
//! the active turn, so agent requests are always answered even between turns.
//!
//! Every agent can be steered. Agents that advertise the `_session/steering`
//! extension take the message into the running turn. For the rest, the turn
//! is cancelled at the agent and continued in the same run with a new prompt
//! carrying the message, which the agent reads with the work done so far.

use async_trait::async_trait;
use meridian_acp::{
    AcpClient, AcpClientEvent, AcpError, AcpEvents, ClientCapabilities, FsCapabilities,
    JsonRpcError, StderrTail, spawn_process,
};
use meridian_core::domain::{
    ContextUsage, InteractionMode, Message, PermissionDecision, ProviderRequestKind, RuntimeMode,
    TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::process::Child;
use tokio::sync::{Mutex, mpsc, oneshot, watch};

use crate::user_input::{InputAdmission, InputRequests, Reply as InputReply, acp_form};
use crate::{
    AssistantStream, ModelOption, PermissionRequest, ProviderAttachment, ProviderCapabilities,
    ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent, ProviderTitleRequest,
    ProviderTurnRequest, ReasoningEffortOption, SteerDelivery, TITLE_OUTPUT_BYTES, auto_approves,
    turn_cwd,
};

const MAX_READ_BYTES: u64 = 8 * 1024 * 1024;
const STEER_METHOD: &str = "_session/steering";
/// How long a steer may wait for the agent to confirm it or to stop for it.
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
    sessions: Mutex<HashMap<ThreadId, Arc<AcpSession>>>,
}

struct LaunchProfile {
    config: AcpProviderConfig,
    discovered: std::sync::Mutex<Option<Discovery>>,
    fixed_model: Option<FixedModel>,
}

struct FixedModel {
    model: ModelOption,
    discover_reasoning: bool,
    _resource: Box<dyn Send + Sync>,
}

type TurnSink = Arc<std::sync::Mutex<Option<mpsc::UnboundedSender<AcpClientEvent>>>>;

struct AcpSession {
    profile: Arc<LaunchProfile>,
    cwd: String,
    client: AcpClient,
    session_id: String,
    agent_name: String,
    opencode: bool,
    images: bool,
    /// The agent serves `_session/steering` for its running turn.
    native_steering: bool,
    turn_lock: Mutex<()>,
    sink: TurnSink,
    active: std::sync::Mutex<Option<ActiveTurn>>,
    child: Mutex<Child>,
    stderr: StderrTail,
    settings: Mutex<SessionSettings>,
}

#[derive(Clone, Debug)]
struct ReasoningControl {
    id: String,
    choices: Vec<ReasoningEffortOption>,
    current: Option<String>,
    boolean: bool,
}

impl ReasoningControl {
    fn default_value(&self, fixed_model: bool) -> Option<String> {
        if fixed_model && self.choices.iter().any(|choice| choice.id == "default") {
            Some("default".into())
        } else {
            self.current.clone()
        }
    }

    fn from_config(config: &Value) -> Option<Self> {
        let option = config.as_array()?.iter().find(|option| {
            matches!(
                option["category"].as_str(),
                Some("thought_level" | "thinking")
            )
        })?;
        let id = str_at(option, "/id")?;
        let boolean = option["type"] == "boolean";
        let (choices, current) = if boolean {
            let choices =
                [("true", "On"), ("false", "Off")].map(|(id, name)| ReasoningEffortOption {
                    id: id.to_owned(),
                    name: Some(name.to_owned()),
                    ..Default::default()
                });
            (
                choices.to_vec(),
                option["currentValue"]
                    .as_bool()
                    .map(|value| value.to_string()),
            )
        } else if option["type"] == "select" {
            let choices = option_values(&option["options"])
                .filter_map(|choice| {
                    Some(ReasoningEffortOption {
                        id: str_at(choice, "/value")?,
                        name: str_at(choice, "/name"),
                        description: str_at(choice, "/description").unwrap_or_default(),
                    })
                })
                .collect::<Vec<_>>();
            (choices, str_at(option, "/currentValue"))
        } else {
            return None;
        };
        (!choices.is_empty()).then_some(Self {
            id,
            choices,
            current,
            boolean,
        })
    }
}

/// Model, mode, and reasoning controls an agent advertised for its session.
#[derive(Clone, Debug, Default)]
struct Discovery {
    models: Vec<ModelOption>,
    /// Agents that expose model choice as a `configOptions` select (for
    /// example OpenCode) are switched with `session/set_config_option`.
    model_config_id: Option<String>,
    current_model: Option<String>,
    modes: Vec<String>,
    mode_config_id: Option<String>,
    current_mode: Option<String>,
    reasoning: Option<ReasoningControl>,
}

impl Discovery {
    fn from_session(result: &Value) -> Self {
        let mut discovery = Self {
            models: options(result.pointer("/models/availableModels"), "modelId", "name"),
            current_model: str_at(result, "/models/currentModelId"),
            modes: options(result.pointer("/modes/availableModes"), "id", "name")
                .into_iter()
                .map(|mode| mode.id)
                .collect(),
            current_mode: str_at(result, "/modes/currentModeId"),
            reasoning: ReasoningControl::from_config(&result["configOptions"]),
            ..Self::default()
        };
        let config_option = |category: &str| {
            result
                .get("configOptions")
                .and_then(Value::as_array)
                .and_then(|options| {
                    options.iter().find(|option| {
                        option.get("category").and_then(Value::as_str) == Some(category)
                    })
                })
        };
        if discovery.models.is_empty()
            && let Some(option) = config_option("model")
        {
            discovery.model_config_id = str_at(option, "/id");
            discovery.models = options(option.get("options"), "value", "name");
            discovery.current_model = str_at(option, "/currentValue");
        }
        if discovery.modes.is_empty()
            && let Some(option) = config_option("mode")
        {
            discovery.mode_config_id = str_at(option, "/id");
            discovery.modes = options(option.get("options"), "value", "name")
                .into_iter()
                .map(|mode| mode.id)
                .collect();
            discovery.current_mode = str_at(option, "/currentValue");
        }
        discovery
    }

    fn catalog(mut self) -> Vec<ModelOption> {
        if self.models.is_empty() && self.reasoning.is_some() {
            self.models.push(ModelOption {
                name: "Default model".to_owned(),
                ..Default::default()
            });
        }
        let active = self
            .current_model
            .as_deref()
            .or_else(|| self.models.first().map(|model| model.id.as_str()))
            .map(str::to_owned);
        for model in &mut self.models {
            model.is_default = Some(model.id.as_str()) == active.as_deref();
            model.reasoning_discovery_pending = !model.is_default;
            if model.is_default
                && let Some(reasoning) = &self.reasoning
            {
                model.reasoning_efforts = reasoning.choices.clone();
                model.default_reasoning_effort = reasoning.current.clone();
            }
        }
        self.models
    }

    async fn select_model(
        &mut self,
        client: &AcpClient,
        session_id: &str,
        model: &str,
    ) -> Result<(), ProviderError> {
        let response = match &self.model_config_id {
            Some(config_id) => {
                client
                    .set_config_option(session_id, config_id, json!(model))
                    .await
            }
            None => client.set_model(session_id, model).await,
        }
        .map_err(|error| ProviderError::Runtime(format!("ACP model switch failed: {error}")))?;
        self.current_model = Some(model.to_owned());
        // The current model's choices cannot be reused after switching.
        self.reasoning = ReasoningControl::from_config(&response["configOptions"]);
        Ok(())
    }

    fn plan_mode(&self) -> Option<&String> {
        self.modes
            .iter()
            .find(|id| id.as_str() == "plan")
            .or_else(|| self.modes.iter().find(|id| id.contains("plan")))
    }
}

/// Handles for the turn in flight. Its receivers close when the turn ends.
struct ActiveTurn {
    run_id: RunId,
    cancel: watch::Sender<bool>,
    steer: mpsc::UnboundedSender<Steer>,
}

struct Steer {
    prompt: Value,
    reply: oneshot::Sender<Result<SteerDelivery, ProviderError>>,
}

struct SessionSettings {
    discovery: Discovery,
    default_mode: Option<String>,
    default_model: Option<String>,
    default_effort: Option<String>,
    mode: Option<String>,
}

impl AcpSession {
    fn failure(&self, context: &str, error: impl std::fmt::Display) -> ProviderError {
        let stderr = self.stderr.snapshot();
        let detail = if stderr.is_empty() {
            String::new()
        } else {
            format!("\nagent stderr:\n{}", last_lines(&stderr, 20))
        };
        ProviderError::Runtime(format!("{}: {context}: {error}{detail}", self.agent_name))
    }
}

/// Clears the turn sink when a turn ends, including early returns.
struct SinkGuard(TurnSink);

impl Drop for SinkGuard {
    fn drop(&mut self) {
        if let Ok(mut sink) = self.0.lock() {
            *sink = None;
        }
    }
}

impl AcpProvider {
    pub fn new(config: AcpProviderConfig) -> Self {
        Self {
            instance_id: config.instance_id.clone(),
            profile: RwLock::new(Arc::new(LaunchProfile {
                config,
                discovered: std::sync::Mutex::new(None),
                fixed_model: None,
            })),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// Pin this instance to the configured model. The resource owns any
    /// isolated launch configuration needed while the driver is registered.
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

    /// Replace a fixed model's launch configuration without interrupting a turn.
    /// Both profiles must use the same agent session storage.
    pub fn replace_fixed_model(&self, updated: Self) {
        let updated = updated
            .profile
            .into_inner()
            .expect("ACP profile lock poisoned");
        let mut current = self.profile.write().expect("ACP profile lock poisoned");
        assert_eq!(self.instance_id, updated.config.instance_id);
        assert!(current.fixed_model.is_some() && updated.fixed_model.is_some());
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
        let mut sessions = self.sessions.lock().await;
        let profile = self.profile();
        let mut resume = None;
        if let Some(session) = sessions.get(&key) {
            let same_profile = Arc::ptr_eq(&session.profile, &profile);
            let same_cwd = session.cwd == cwd;
            if same_profile && same_cwd && session.client.close_reason().is_none() {
                return Ok(session.clone());
            }
            let reload = same_cwd && !same_profile && profile.fixed_model.is_some();
            if !same_cwd || reload {
                let _turn = session.turn_lock.lock().await;
                let _ = session.child.lock().await.kill().await;
                // Loading a session from another checkout can retain its old directory.
                if reload {
                    resume = Some(session.session_id.as_str());
                }
            }
        }
        let session = Arc::new(profile.open_session(cwd, resume).await?);
        sessions.insert(key, session.clone());
        Ok(session)
    }
}

impl LaunchProfile {
    fn remember(&self, discovery: &Discovery) {
        *self
            .discovered
            .lock()
            .expect("ACP discovery mutex poisoned") = Some(discovery.clone());
    }

    /// Starts the agent just long enough to read its session options.
    async fn probe(&self, cwd: &str, model: Option<&str>) -> Result<Discovery, ProviderError> {
        let process = spawn_process(
            &self.config.program,
            &self.config.args,
            Some(PathBuf::from(cwd)),
            &self.config.env,
        )
        .await
        .map_err(|error| self.spawn_error(error))?;
        let mut child = process.child;
        let sink: TurnSink = Arc::default();
        spawn_pump(process.client.clone(), process.events, sink);
        let result = async {
            let init = process
                .client
                .initialize(
                    "meridian",
                    env!("CARGO_PKG_VERSION"),
                    &client_capabilities(),
                )
                .await
                .map_err(|error| ProviderError::Runtime(format!("initialize failed: {error}")))?;
            let created = process
                .client
                .session_new(cwd, self.config.mcp_servers.clone())
                .await
                .map_err(|error| {
                    ProviderError::Runtime(format!(
                        "session/new failed: {error}{}",
                        auth_hint(&init)
                    ))
                })?;
            let mut discovery = Discovery::from_session(&created.result);
            if let Some(model) = model
                && discovery.current_model.as_deref() != Some(model)
            {
                if !discovery.models.iter().any(|option| option.id == model) {
                    return Err(ProviderError::Runtime(format!(
                        "ACP does not advertise model {model}"
                    )));
                }
                discovery
                    .select_model(&process.client, &created.session_id, model)
                    .await?;
            }
            Ok(discovery)
        };
        let result = tokio::time::timeout(std::time::Duration::from_secs(20), result).await;
        let _ = child.kill().await;
        let discovery = result
            .map_err(|_| ProviderError::Runtime("ACP model discovery timed out".to_owned()))??;
        if model.is_none() {
            self.remember(&discovery);
        }
        Ok(discovery)
    }

    fn spawn_error(&self, error: std::io::Error) -> ProviderError {
        ProviderError::Runtime(format!(
            "{}: failed to start `{}`: {error}",
            self.config.instance_id, self.config.program
        ))
    }

    async fn open_session(
        self: &Arc<Self>,
        cwd: String,
        resume: Option<&str>,
    ) -> Result<AcpSession, ProviderError> {
        let process = spawn_process(
            &self.config.program,
            &self.config.args,
            Some(PathBuf::from(&cwd)),
            &self.config.env,
        )
        .await
        .map_err(|error| self.spawn_error(error))?;
        let sink: TurnSink = Arc::default();
        let replay = if resume.is_some() {
            Some(process.events)
        } else {
            spawn_pump(process.client.clone(), process.events, sink.clone());
            None
        };

        let mut session = AcpSession {
            profile: self.clone(),
            cwd,
            client: process.client,
            session_id: String::new(),
            agent_name: self.config.instance_id.clone(),
            opencode: false,
            images: false,
            native_steering: false,
            turn_lock: Mutex::new(()),
            sink,
            active: std::sync::Mutex::new(None),
            child: Mutex::new(process.child),
            stderr: process.stderr,
            settings: Mutex::new(SessionSettings {
                discovery: Discovery::default(),
                default_mode: None,
                default_model: None,
                default_effort: None,
                mode: None,
            }),
        };
        let init = session
            .client
            .initialize(
                "meridian",
                env!("CARGO_PKG_VERSION"),
                &client_capabilities(),
            )
            .await
            .map_err(|error| session.failure("initialize failed", error))?;
        session.opencode = init["agentInfo"]["name"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case("opencode"));
        session.images = init
            .pointer("/agentCapabilities/promptCapabilities/image")
            .and_then(Value::as_bool)
            == Some(true);
        session.native_steering = init.pointer("/_meta/steering/supported") == Some(&json!(true));
        if let Some(name) = init
            .pointer("/agentInfo/title")
            .or_else(|| init.pointer("/agentInfo/name"))
            .and_then(Value::as_str)
        {
            session.agent_name = format!("{} ({name})", self.config.instance_id);
        }
        let discovery = if let Some(id) = resume {
            let result = session
                .client
                .session_load(id, &session.cwd, self.config.mcp_servers.clone())
                .await
                .map_err(|error| session.failure("session/load failed", error))?;
            session.session_id = id.to_owned();
            Discovery::from_session(&result)
        } else {
            let created = session
                .client
                .session_new(&session.cwd, self.config.mcp_servers.clone())
                .await
                .map_err(|error| {
                    let hint = auth_hint(&init);
                    session.failure("session/new failed", format!("{error}{hint}"))
                })?;
            session.session_id = created.session_id;
            Discovery::from_session(&created.result)
        };
        if let Some(mut history) = replay {
            // Load replays history before replying. Meridian already has it.
            while history.try_recv().is_ok() {}
            spawn_pump(session.client.clone(), history, session.sink.clone());
        }
        self.remember(&discovery);
        let settings = session.settings.get_mut();
        settings.default_model = discovery.current_model.clone();
        settings.default_effort = discovery
            .reasoning
            .as_ref()
            .and_then(|control| control.default_value(self.fixed_model.is_some()));
        settings.mode = discovery.current_mode.clone();
        settings.default_mode = discovery.current_mode.clone();
        settings.discovery = discovery;
        Ok(session)
    }

    async fn apply_settings(
        &self,
        session: &AcpSession,
        request: &ProviderTurnRequest,
    ) -> Result<(), ProviderError> {
        let mut settings = session.settings.lock().await;
        let selection = &request.thread.model_selection;
        if let Some(FixedModel { model, .. }) = &self.fixed_model
            && (settings.discovery.current_model.as_deref() != Some(model.id.as_str())
                || selection.model.as_deref().is_some_and(|id| id != model.id))
        {
            return Err(ProviderError::Runtime(
                "The coding agent did not select the configured model. Custom models require OpenCode 2.x."
                    .into(),
            ));
        }
        let wanted_model = selection.model.clone().or_else(|| {
            settings.discovery.model_config_id.as_ref()?;
            settings.default_model.clone()
        });
        if let Some(model) = wanted_model.as_deref()
            && settings.discovery.current_model.as_deref() != Some(model)
            && settings
                .discovery
                .models
                .iter()
                .any(|option| option.id == model)
        {
            settings
                .discovery
                .select_model(&session.client, &session.session_id, model)
                .await?;
            settings.default_effort = settings
                .discovery
                .reasoning
                .as_ref()
                .and_then(|control| control.current.clone());
        }
        let wanted_mode = match request.thread.interaction_mode {
            InteractionMode::Plan => settings.discovery.plan_mode().cloned(),
            InteractionMode::Default => settings.default_mode.clone(),
        };
        if let Some(mode) = wanted_mode
            && settings.mode.as_deref() != Some(mode.as_str())
        {
            let result = match &settings.discovery.mode_config_id {
                Some(config_id) => {
                    session
                        .client
                        .set_config_option(&session.session_id, config_id, json!(mode))
                        .await
                }
                None => session.client.set_mode(&session.session_id, &mode).await,
            };
            match result {
                Ok(response) => {
                    settings.mode = Some(mode);
                    if response.get("configOptions").is_some() {
                        settings.discovery.reasoning =
                            ReasoningControl::from_config(&response["configOptions"]);
                    }
                }
                Err(error) => tracing::warn!(%error, mode, "ACP mode switch failed"),
            }
        }
        let wanted_effort = selection
            .options
            .get("effort")
            .or_else(|| selection.options.get("reasoningEffort"))
            .and_then(Value::as_str);
        let wanted_effort = wanted_effort.filter(|wanted| {
            self.fixed_model.is_none()
                || settings
                    .discovery
                    .reasoning
                    .as_ref()
                    .is_some_and(|control| {
                        control.choices.iter().any(|choice| choice.id == *wanted)
                    })
        });
        let Some(target) = wanted_effort
            .or(settings.default_effort.as_deref())
            .map(str::to_owned)
        else {
            return Ok(());
        };
        let Some(control) = settings
            .discovery
            .reasoning
            .as_mut()
            .filter(|control| control.choices.iter().any(|choice| choice.id == target))
        else {
            return if wanted_effort.is_some() {
                Err(ProviderError::Runtime(format!(
                    "The active ACP model does not offer reasoning level {target}"
                )))
            } else {
                Ok(())
            };
        };
        if control.current.as_deref() == Some(&target) {
            return Ok(());
        }
        let value = if control.boolean {
            json!(target == "true")
        } else {
            json!(target)
        };
        let response = session
            .client
            .set_config_option(&session.session_id, &control.id, value)
            .await
            .map_err(|error| session.failure("reasoning setting failed", error))?;
        control.current = Some(target);
        if response.get("configOptions").is_some() {
            settings.discovery.reasoning =
                ReasoningControl::from_config(&response["configOptions"]);
        }
        Ok(())
    }
}

fn client_capabilities() -> ClientCapabilities {
    ClientCapabilities {
        fs: FsCapabilities {
            read_text_file: true,
            write_text_file: true,
        },
        terminal: false,
        elicitation: Some(Default::default()),
    }
}

/// The message text plus native images the agent accepts, and the image bytes sent.
async fn prompt_blocks(
    session: &AcpSession,
    text: &str,
    attachments: &[ProviderAttachment],
) -> Result<(Value, usize), ProviderError> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut prompt = vec![json!({
        "type": "text", "text": crate::prompt_text(text, attachments),
    })];
    let mut native_image_bytes = 0;
    if session.images {
        for attachment in attachments.iter().filter(|file| file.native_image()) {
            if native_image_bytes + attachment.metadata.size > 8 * 1024 * 1024 {
                continue;
            }
            let bytes = tokio::fs::read(&attachment.path)
                .await
                .map_err(|_| ProviderError::Runtime("Could not read the attached image.".into()))?;
            native_image_bytes += bytes.len();
            prompt.push(json!({
                "type": "image",
                "mimeType": attachment.metadata.media_type,
                "data": STANDARD.encode(bytes),
            }));
        }
    }
    Ok((Value::Array(prompt), native_image_bytes))
}

/// Delivers a steer through the agent's `_session/steering` extension. The
/// agent keeps the input when it has no turn to put it in.
async fn native_steer(
    client: &AcpClient,
    session_id: &str,
    prompt: Value,
) -> Result<SteerDelivery, ProviderError> {
    let params = json!({
        "sessionId": session_id,
        "prompt": prompt,
        "_meta": { "steering": { "idleBehavior": "promptRequired" } },
    });
    match tokio::time::timeout(STEER_TIMEOUT, client.request(STEER_METHOD, params)).await {
        Ok(Ok(result)) => match result.get("outcome").and_then(Value::as_str) {
            Some("injected" | "startedNewTurn") => Ok(SteerDelivery::Accepted),
            // `failed` means the agent did not apply the input.
            Some("promptRequired" | "failed") => Ok(SteerDelivery::Unavailable),
            other => Err(ProviderError::Runtime(format!(
                "The agent answered the steering message with an unknown outcome: {}",
                other.unwrap_or("none")
            ))),
        },
        Ok(Err(AcpError::JsonRpc(-32601 | -32602, _))) => Ok(SteerDelivery::Unavailable),
        _ => Err(ProviderError::Runtime(
            "The agent did not confirm whether it received the steering message.".into(),
        )),
    }
}

fn spawn_pump(client: AcpClient, mut events: AcpEvents, sink: TurnSink) {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            let unrouted = {
                let sink = sink.lock().expect("ACP sink mutex poisoned");
                match sink.as_ref() {
                    Some(tx) => tx.send(event).err().map(|error| error.0),
                    None => Some(event),
                }
            };
            if let Some(AcpClientEvent::Request { id, method, .. }) = unrouted {
                let _ = client
                    .respond_error(
                        id,
                        JsonRpcError {
                            code: -32603,
                            message: format!("no active turn to handle {method}"),
                            data: None,
                        },
                    )
                    .await;
            }
        }
    });
}

#[async_trait]
impl ProviderDriver for AcpProvider {
    fn instance_id(&self) -> &str {
        &self.instance_id
    }

    fn descriptor(&self) -> ProviderDescriptor {
        let profile = self.profile();
        let discovered = profile
            .discovered
            .lock()
            .expect("ACP discovery mutex poisoned")
            .clone()
            .unwrap_or_default();
        ProviderDescriptor {
            instance_id: self.instance_id.clone(),
            display_name: profile.config.display_name.clone(),
            driver: "acp".to_owned(),
            capabilities: ProviderCapabilities {
                interrupt: true,
                steer: true,
                approvals: true,
                plan_mode: discovered.plan_mode().is_some(),
                model_selection: profile.fixed_model.is_some() || !discovered.models.is_empty(),
                reasoning: true,
                reasoning_effort: discovered.reasoning.is_some(),
                // ACP has no completion API. Meridian uses a fresh session only
                // when the agent advertises a plan/read-only mode that can be
                // enforced for the isolated prompt.
                title_generation: discovered.plan_mode().is_some(),
            },
        }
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
        Ok(profile.probe(cwd, Some(model)).await?.catalog())
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let session = self.session_for(&request).await?;
        let _turn_guard = session.turn_lock.lock().await;
        session.profile.apply_settings(&session, &request).await?;
        let (turn_tx, mut turn_rx) = mpsc::unbounded_channel();
        *session.sink.lock().expect("ACP sink mutex poisoned") = Some(turn_tx);
        let _sink_guard = SinkGuard(session.sink.clone());
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (steer_tx, mut steer_rx) = mpsc::unbounded_channel();
        *session.active.lock().expect("ACP turn mutex poisoned") = Some(ActiveTurn {
            run_id: request.run.id.clone(),
            cancel: cancel_tx,
            steer: steer_tx,
        });

        let mut turn = TurnState {
            session: session.clone(),
            input: InputRequests::new(&request, events.clone(), cancel_rx.clone()),
            events: events.clone(),
            thread_id: request.thread.id.clone(),
            run_id: request.run.id.clone(),
            runtime_mode: request.thread.runtime_mode.clone(),
            workspace_root: PathBuf::from(&session.cwd),
            attachment_paths: request
                .attachments
                .iter()
                .map(|file| file.path.clone())
                .collect(),
            permission_handler: request.permission_handler.clone(),
            cancel: cancel_rx,
            message: None,
            reasoning: None,
            plan: None,
            tools: HashMap::new(),
            question_tools: Default::default(),
            open_permissions: Arc::default(),
            resend: None,
            cancelled_for_steer: false,
        };
        let (prompt, native_image_bytes) =
            prompt_blocks(&session, &request.prompt.text, &request.attachments).await?;
        let prompt = session
            .client
            .start_ordered_prompt(&session.session_id, prompt)
            .await
            .map_err(|error| {
                if native_image_bytes != 0 {
                    ProviderError::Runtime(
                        "Could not send the message and images to the agent.".into(),
                    )
                } else {
                    session.failure("session/prompt failed", error)
                }
            })?;
        turn.emit(ProviderEvent::TurnStarted {
            thread_id: turn.thread_id.clone(),
            run_id: turn.run_id.clone(),
        })
        .await?;

        let mut prompt_future = Box::pin(prompt.response());
        let mut steered = false;
        let result = loop {
            let deadline = turn
                .resend
                .as_ref()
                .map_or_else(tokio::time::Instant::now, |(_, deadline)| *deadline);
            let result = tokio::select! {
                biased;
                Some(event) = turn_rx.recv() => {
                    turn.handle(event).await?;
                    continue;
                }
                result = &mut prompt_future => result,
                Some(steer) = steer_rx.recv() => {
                    turn.steer(steer).await?;
                    continue;
                }
                answer = turn.input.next() => {
                    turn.input.finish(&session.client, answer).await?;
                    continue;
                }
                _ = tokio::time::sleep_until(deadline), if turn.resend.is_some() => {
                    // The agent has not stopped yet. The message goes back to
                    // the queue and runs as the next turn instead.
                    if let Some((steer, _)) = turn.resend.take() {
                        let _ = steer.reply.send(Ok(SteerDelivery::Unavailable));
                    }
                    continue;
                }
            };
            // The pump has forwarded every update that preceded the response.
            while let Ok(event) = turn_rx.try_recv() {
                turn.handle(event).await?;
            }
            let Some((steer, _)) = turn.resend.take() else {
                break result;
            };
            if *turn.cancel.borrow() || session.client.close_reason().is_some() {
                let _ = steer.reply.send(Ok(SteerDelivery::Unavailable));
                break result;
            }
            // The agent stopped for the steer; the run continues with it.
            let next = session
                .client
                .start_ordered_prompt(&session.session_id, steer.prompt)
                .await
                .map_err(|error| session.failure("session/prompt failed", error));
            match next {
                Ok(next) => {
                    let _ = steer.reply.send(Ok(SteerDelivery::Accepted));
                    turn.begin_prompt().await?;
                    prompt_future = Box::pin(next.response());
                    steered = true;
                }
                Err(error) => {
                    let _ = steer.reply.send(Ok(SteerDelivery::Unavailable));
                    return Err(error);
                }
            }
        };
        let interrupted = *turn.cancel.borrow();
        let (status, error) = match result {
            // Only a steer that gave up cancelled this prompt; the run is done.
            Ok(result)
                if turn.cancelled_for_steer
                    && !interrupted
                    && result.get("stopReason").and_then(Value::as_str) == Some("cancelled") =>
            {
                (TerminalRunStatus::Completed, None)
            }
            Ok(result) => stop_status(
                result.get("stopReason").and_then(Value::as_str),
                interrupted,
            ),
            Err(_) if native_image_bytes != 0 && !steered => (
                TerminalRunStatus::Failed,
                Some("The agent could not process the message and images.".into()),
            ),
            Err(error) => {
                if session.client.close_reason().is_some() {
                    return Err(session.failure("agent exited during turn", error));
                }
                (
                    TerminalRunStatus::Failed,
                    Some(match session.failure("session/prompt failed", error) {
                        ProviderError::Runtime(message) => message,
                        other => other.to_string(),
                    }),
                )
            }
        };
        turn.emit(ProviderEvent::TurnFinished {
            thread_id: turn.thread_id.clone(),
            run_id: turn.run_id.clone(),
            status,
            error,
        })
        .await
    }

    async fn generate_title(
        &self,
        request: ProviderTitleRequest,
    ) -> Result<Option<String>, ProviderError> {
        let profile = self.profile();
        let plan_mode = profile
            .discovered
            .lock()
            .expect("ACP discovery mutex poisoned")
            .as_ref()
            .and_then(|discovery| discovery.plan_mode().cloned());
        let Some(plan_mode) = plan_mode else {
            return Ok(None);
        };
        // ACP has no lightweight completion endpoint. Run the isolated prompt
        // in a disposable directory, with MCP servers disabled and plan mode
        // enforced, so quoted conversation text cannot turn into file writes
        // or command execution through a prompt-injection attack.
        let directory = tempfile::Builder::new()
            .prefix("meridian-title-")
            .tempdir()
            .map_err(|error| ProviderError::Runtime(format!("title workspace failed: {error}")))?;
        let cwd = directory.path().to_string_lossy().into_owned();
        let process = spawn_process(
            &profile.config.program,
            &profile.config.args,
            Some(PathBuf::from(&cwd)),
            &profile.config.env,
        )
        .await
        .map_err(|error| profile.spawn_error(error))?;
        let mut child = process.child;
        let client = process.client;
        let mut events = process.events;
        let stderr = process.stderr;
        let agent_name = profile.config.instance_id.clone();
        let failure = |context: &str, error: &dyn std::fmt::Display| {
            let tail = stderr.snapshot();
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!("\nagent stderr:\n{}", last_lines(&tail, 20))
            };
            ProviderError::Runtime(format!("{agent_name}: {context}: {error}{detail}"))
        };
        let result = async {
            client
                .initialize("meridian", env!("CARGO_PKG_VERSION"), &client_capabilities())
                .await
                .map_err(|error| failure("initialize failed", &error))?;
            let created = client
                .session_new(&cwd, json!([]))
                .await
                .map_err(|error| failure("title session/new failed", &error))?;
            let session_id = created.session_id;
            let mut discovery = Discovery::from_session(&created.result);
            let wanted_model = profile
                .fixed_model
                .as_ref()
                .map(|fixed| fixed.model.id.as_str())
                .or(request.thread.model_selection.model.as_deref());
            if let Some(model) = wanted_model
                && discovery.current_model.as_deref() != Some(model)
                && discovery.models.iter().any(|option| option.id == model)
            {
                discovery
                    .select_model(&client, &session_id, model)
                    .await
                    .map_err(|error| failure("title model switch failed", &error))?;
            }
            let mode_result = match &discovery.mode_config_id {
                Some(config_id) => {
                    client
                        .set_config_option(&session_id, config_id, json!(plan_mode))
                        .await
                }
                None => client.set_mode(&session_id, &plan_mode).await,
            };
            mode_result.map_err(|error| failure("title plan mode failed", &error))?;
            if let Some(control) = &discovery.reasoning {
                let cheap = ["low", "minimal", "false"]
                    .iter()
                    .find(|wanted| control.choices.iter().any(|choice| choice.id == **wanted))
                    .map(|wanted| (*wanted).to_owned());
                if let Some(cheap) = cheap {
                    let value = if control.boolean {
                        json!(cheap == "true")
                    } else {
                        json!(cheap)
                    };
                    let _ = client
                        .set_config_option(&session_id, &control.id, value)
                        .await;
                }
            }
            let prompt = json!([{ "type": "text", "text": request.prompt }]);
            let pending = client
                .start_ordered_prompt(&session_id, prompt)
                .await
                .map_err(|error| failure("title session/prompt failed", &error))?;
            let response = pending.response();
            tokio::pin!(response);
            let mut output = String::new();
            let mut cancel_sent = false;
            loop {
                tokio::select! {
                    biased;
                    event = events.recv() => {
                        let Some(event) = event else {
                            return Err(failure("title agent transport closed", &"event stream ended"));
                        };
                        match event {
                            AcpClientEvent::Notification { method, params, .. }
                                if method == "session/update" =>
                            {
                                if params.get("sessionId").and_then(Value::as_str)
                                    == Some(session_id.as_str())
                                {
                                    let update = params.get("update").cloned().unwrap_or(Value::Null);
                                    if update.get("sessionUpdate").and_then(Value::as_str)
                                        == Some("agent_message_chunk")
                                        && let Some(text) = content_text(update.get("content"))
                                    {
                                        output.push_str(&text);
                                        if !cancel_sent
                                            && (output.len() >= TITLE_OUTPUT_BYTES
                                                || output.contains('\n'))
                                        {
                                            cancel_sent = true;
                                            let _ = client.cancel(&session_id).await;
                                        }
                                    }
                                }
                            }
                            AcpClientEvent::Request { id, method, .. } => {
                                let _ = client.respond_error(id, JsonRpcError {
                                    code: -32603,
                                    message: format!("title generation cannot use {method}"),
                                    data: None,
                                }).await;
                            }
                            AcpClientEvent::Closed { reason } => {
                                return Err(failure("title agent transport closed", &reason));
                            }
                            AcpClientEvent::Malformed { .. } | AcpClientEvent::Notification { .. } => {}
                        }
                    }
                    result = &mut response => {
                        let result = result.map_err(|error| failure("title session/prompt failed", &error))?;
                        let reason = result.get("stopReason").and_then(Value::as_str).unwrap_or("");
                        let text = output.trim().to_owned();
                        return if text.is_empty() {
                            if reason == "cancelled" {
                                Ok(None)
                            } else {
                                Err(failure("title generation returned no text", &reason))
                            }
                        } else {
                            Ok(Some(text))
                        };
                    }
                }
            }
        }
        .await;
        let _ = child.kill().await;
        result
    }

    async fn steer_turn(
        &self,
        thread_id: &ThreadId,
        run_id: &RunId,
        message: &Message,
        attachments: &[ProviderAttachment],
    ) -> Result<SteerDelivery, ProviderError> {
        let Some(session) = self.sessions.lock().await.get(thread_id).cloned() else {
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
        // A turn that ends before taking the steer drops it unanswered.
        delivery.await.unwrap_or(Ok(SteerDelivery::Unavailable))
    }

    async fn interrupt_turn(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<(), ProviderError> {
        let Some(session) = self.sessions.lock().await.get(&thread_id).cloned() else {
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

    async fn close_thread(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        if let Some(session) = self.sessions.lock().await.remove(&thread_id)
            && let Err(error) = session.child.lock().await.kill().await
        {
            tracing::warn!(%error, "failed to kill ACP child process");
        }
        Ok(())
    }
}

impl LaunchProfile {
    async fn list_models(&self, cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        let cached = self
            .discovered
            .lock()
            .expect("ACP discovery mutex poisoned")
            .clone();
        if let Some(fixed) = &self.fixed_model {
            let mut model = fixed.model.clone();
            if fixed.discover_reasoning {
                let discovery = match cached {
                    Some(discovery) => discovery,
                    None => self.probe(cwd, None).await?,
                };
                let control = discovery.reasoning.filter(|_| {
                    discovery.current_model.as_deref() == Some(model.id.as_str())
                }).ok_or_else(|| ProviderError::Runtime(
                    "The coding agent did not advertise reasoning choices for the configured model.".into()
                ))?;
                model.default_reasoning_effort = control.default_value(true);
                model.reasoning_efforts = control.choices;
            }
            return Ok(vec![model]);
        }
        match cached {
            Some(discovery) => Ok(discovery.catalog()),
            None => Ok(self.probe(cwd, None).await?.catalog()),
        }
    }
}

struct ToolCall {
    item_id: TurnItemId,
    payload: Map<String, Value>,
}

struct TurnState {
    session: Arc<AcpSession>,
    input: InputRequests,
    events: mpsc::Sender<ProviderEvent>,
    thread_id: ThreadId,
    run_id: RunId,
    runtime_mode: RuntimeMode,
    workspace_root: PathBuf,
    attachment_paths: Vec<PathBuf>,
    permission_handler: Arc<dyn crate::PermissionHandler>,
    cancel: watch::Receiver<bool>,
    /// Assistant text after a tool call or thought starts a new message so
    /// the timeline keeps text and activity interleaved as the agent sent it.
    message: Option<(MessageId, AssistantStream)>,
    reasoning: Option<TurnItemId>,
    plan: Option<TurnItemId>,
    tools: HashMap<String, ToolCall>,
    question_tools: std::collections::HashSet<String>,
    /// Permission requests still waiting for the user.
    open_permissions: Arc<AtomicUsize>,
    /// A steer waiting for the cancelled prompt to end, and its deadline.
    resend: Option<(Steer, tokio::time::Instant)>,
    /// This turn's prompt was cancelled for a steer that never resumed it.
    cancelled_for_steer: bool,
}

impl TurnState {
    async fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.events
            .send(event)
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }

    /// ACP has no end-of-thought update: a thought is over once the agent
    /// sends anything else, so it is completed then rather than at turn end.
    async fn settle_reasoning(&mut self) -> Result<(), ProviderError> {
        let Some(item_id) = self.reasoning.take() else {
            return Ok(());
        };
        self.emit(self.item(
            item_id,
            TurnItemKind::Reasoning,
            TurnItemStatus::Completed,
            None,
            None,
            None,
            false,
        ))
        .await
    }

    async fn steer(&mut self, steer: Steer) -> Result<(), ProviderError> {
        if *self.cancel.borrow() || self.resend.is_some() {
            let _ = steer.reply.send(Ok(SteerDelivery::Unavailable));
            return Ok(());
        }
        if self.session.native_steering {
            // Output after the steer is a new reply, whatever the agent says.
            self.settle_reasoning().await?;
            self.message = None;
            let client = self.session.client.clone();
            let session_id = self.session.session_id.clone();
            tokio::spawn(async move {
                let delivery = native_steer(&client, &session_id, steer.prompt).await;
                let _ = steer.reply.send(delivery);
            });
            return Ok(());
        }
        // Cancelling would also cancel what the user is answering.
        if !self.input.is_empty() || self.open_permissions.load(Ordering::SeqCst) != 0 {
            let _ = steer.reply.send(Ok(SteerDelivery::Unavailable));
            return Ok(());
        }
        self.session
            .client
            .cancel(&self.session.session_id)
            .await
            .map_err(|error| self.session.failure("session/cancel failed", error))?;
        self.cancelled_for_steer = true;
        self.resend = Some((steer, tokio::time::Instant::now() + STEER_TIMEOUT));
        Ok(())
    }

    /// Starts tracking a follow-up prompt in the same run. Tool calls the
    /// cancelled prompt left open are closed, and tool ids may be reused.
    async fn begin_prompt(&mut self) -> Result<(), ProviderError> {
        self.cancelled_for_steer = false;
        self.settle_reasoning().await?;
        self.message = None;
        self.plan = None;
        self.question_tools.clear();
        for tool in std::mem::take(&mut self.tools).into_values() {
            let status = tool_status(tool.payload.get("status").and_then(Value::as_str));
            if matches!(status, TurnItemStatus::Pending | TurnItemStatus::Streaming) {
                self.emit(self.item(
                    tool.item_id,
                    TurnItemKind::ToolCall,
                    TurnItemStatus::Cancelled,
                    None,
                    None,
                    None,
                    false,
                ))
                .await?;
            }
        }
        Ok(())
    }

    async fn handle(&mut self, event: AcpClientEvent) -> Result<(), ProviderError> {
        match event {
            AcpClientEvent::Notification {
                method,
                params,
                received_at,
            } if method == "session/update" => {
                if params.get("sessionId").and_then(Value::as_str)
                    != Some(self.session.session_id.as_str())
                {
                    return Ok(());
                }
                self.on_update(
                    params.get("update").cloned().unwrap_or(Value::Null),
                    received_at,
                )
                .await
            }
            AcpClientEvent::Request { id, method, params } => {
                self.on_request(id, &method, params).await
            }
            AcpClientEvent::Notification { method, params, .. } if method == "$/cancel_request" => {
                self.input.withdraw(&params["requestId"]).await
            }
            AcpClientEvent::Closed { reason } => {
                Err(self.session.failure("agent transport closed", reason))
            }
            AcpClientEvent::Malformed { error } => {
                tracing::debug!(%error, "ignored malformed ACP message");
                Ok(())
            }
            AcpClientEvent::Notification { .. } => Ok(()),
        }
    }

    async fn on_update(
        &mut self,
        update: Value,
        received_at: Instant,
    ) -> Result<(), ProviderError> {
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("config_option_update") => {
                self.session.settings.lock().await.discovery.reasoning =
                    ReasoningControl::from_config(&update["configOptions"]);
                Ok(())
            }
            Some("usage_update") => {
                let Some(used) = update.get("used").and_then(Value::as_u64) else {
                    return Ok(());
                };
                let size = update.get("size").and_then(Value::as_u64);
                self.emit(ProviderEvent::ContextUsage {
                    thread_id: self.thread_id.clone(),
                    run_id: self.run_id.clone(),
                    usage: ContextUsage::new(used, size),
                })
                .await
            }
            Some("agent_message_chunk") => {
                let Some(text) =
                    content_text(update.get("content")).filter(|text| !text.is_empty())
                else {
                    return Ok(());
                };
                self.settle_reasoning().await?;
                let (message_id, stream) = self.message.get_or_insert_with(Default::default);
                let message_id = message_id.clone();
                let stream_timing = Some(stream.record(received_at, text.len()));
                self.emit(ProviderEvent::AssistantDelta {
                    thread_id: self.thread_id.clone(),
                    run_id: self.run_id.clone(),
                    message_id,
                    text,
                    stream_timing,
                })
                .await
            }
            Some("agent_thought_chunk") => {
                let Some(text) = content_text(update.get("content")) else {
                    return Ok(());
                };
                self.message = None;
                let item_id = self.reasoning.get_or_insert_with(TurnItemId::new).clone();
                self.emit(self.item(
                    item_id,
                    TurnItemKind::Reasoning,
                    TurnItemStatus::Streaming,
                    None,
                    Some(text),
                    None,
                    true,
                ))
                .await
            }
            Some("plan") => {
                self.message = None;
                self.settle_reasoning().await?;
                let entries = update.get("entries").cloned().unwrap_or(json!([]));
                let item_id = self.plan.get_or_insert_with(TurnItemId::new).clone();
                let text = plan_text(&entries);
                self.emit(self.item(
                    item_id,
                    TurnItemKind::Plan,
                    TurnItemStatus::Streaming,
                    Some("Plan".to_owned()),
                    Some(text),
                    Some(json!({ "entries": entries })),
                    false,
                ))
                .await
            }
            Some("tool_call") | Some("tool_call_update") => {
                self.message = None;
                self.settle_reasoning().await?;
                let Some(external_id) = update.get("toolCallId").and_then(Value::as_str) else {
                    return Ok(());
                };
                if update.get("name").and_then(Value::as_str) == Some("AskUserQuestion")
                    || update
                        .pointer("/_meta/claudeCode/toolName")
                        .and_then(Value::as_str)
                        == Some("AskUserQuestion")
                {
                    self.question_tools.insert(external_id.to_owned());
                }
                if self.question_tools.contains(external_id) {
                    return Ok(());
                }
                let tool = self
                    .tools
                    .entry(external_id.to_owned())
                    .or_insert_with(|| ToolCall {
                        item_id: TurnItemId::new(),
                        payload: Map::new(),
                    });
                if let Value::Object(fields) = &update {
                    for (key, value) in fields {
                        if key != "sessionUpdate" && !value.is_null() {
                            tool.payload.insert(key.clone(), value.clone());
                        }
                    }
                }
                let payload = Value::Object(tool.payload.clone());
                let item_id = tool.item_id.clone();
                let status = tool_status(payload.get("status").and_then(Value::as_str));
                if self.session.opencode
                    && payload["name"] == "question"
                    && matches!(status, TurnItemStatus::Pending | TurnItemStatus::Streaming)
                {
                    // OpenCode starts the tool before asking. Only show the tool
                    // if it finishes without an elicitation to replace it.
                    return Ok(());
                }
                let title = payload
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let text = tool_text(payload.get("content"));
                self.emit(self.item(
                    item_id,
                    TurnItemKind::ToolCall,
                    status,
                    title,
                    text,
                    Some(payload),
                    false,
                ))
                .await
            }
            _ => Ok(()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn item(
        &self,
        item_id: TurnItemId,
        kind: TurnItemKind,
        status: TurnItemStatus,
        title: Option<String>,
        text: Option<String>,
        payload: Option<Value>,
        append_text: bool,
    ) -> ProviderEvent {
        ProviderEvent::TurnItemUpdate {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            item_id,
            kind,
            status,
            title,
            text,
            payload,
            append_text,
        }
    }

    async fn on_request(
        &mut self,
        id: Value,
        method: &str,
        params: Value,
    ) -> Result<(), ProviderError> {
        let response = match method {
            "session/request_permission" => {
                self.settle_reasoning().await?;
                return self.on_permission(id, params).await;
            }
            "elicitation/create" | "session/create_elicitation" => {
                self.settle_reasoning().await?;
                return self.on_elicitation(id, params).await;
            }
            "fs/read_text_file" => self.read_text_file(&params).await,
            "fs/write_text_file" => self.write_text_file(&params).await,
            _ => Err(JsonRpcError {
                code: -32601,
                message: format!("method not supported by Meridian: {method}"),
                data: None,
            }),
        };
        let sent = match response {
            Ok(result) => self.session.client.respond(id, result).await,
            Err(error) => self.session.client.respond_error(id, error).await,
        };
        sent.map_err(|error| {
            self.session
                .failure("failed to answer agent request", error)
        })
    }

    async fn on_elicitation(&mut self, id: Value, params: Value) -> Result<(), ProviderError> {
        let matches_session = params["sessionId"].as_str() == Some(&self.session.session_id);
        let form = matches_session
            .then(|| acp_form(&params, self.session.opencode))
            .flatten();
        let admission = self
            .input
            .open(
                &self.session.client,
                id,
                form,
                InputReply::Acp(Default::default()),
                None,
            )
            .await?;
        if matches_session && !matches!(admission, InputAdmission::Ignored) {
            if let Some(tool_id) = params["toolCallId"].as_str() {
                self.question_tools.insert(tool_id.to_owned());
                self.tools.remove(tool_id);
            }
            if matches!(admission, InputAdmission::Unavailable) {
                return self
                    .emit(self.item(
                        TurnItemId::new(),
                        TurnItemKind::Error,
                        TurnItemStatus::Failed,
                        Some("Agent question not shown".into()),
                        Some("Meridian couldn't display this request. Ask the agent to ask in chat instead.".into()),
                        None,
                        false,
                    ))
                    .await;
            }
        }
        Ok(())
    }

    async fn on_permission(&mut self, id: Value, params: Value) -> Result<(), ProviderError> {
        let tool_kind = params
            .pointer("/toolCall/kind")
            .and_then(Value::as_str)
            .unwrap_or("other");
        let kind = match tool_kind {
            "execute" => ProviderRequestKind::Command,
            "edit" | "delete" | "move" => ProviderRequestKind::FileChange,
            "read" | "search" => ProviderRequestKind::FileRead,
            _ => ProviderRequestKind::Permission,
        };
        if auto_approves(&self.runtime_mode, &kind) {
            let response = permission_response(&PermissionDecision::Accept, &params);
            return self
                .session
                .client
                .respond(id, response)
                .await
                .map_err(|error| self.session.failure("failed to answer permission", error));
        }

        let request_id = RuntimeRequestId::new();
        let prompt = params
            .pointer("/toolCall/title")
            .or_else(|| params.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("The agent requested permission")
            .to_owned();
        self.emit(ProviderEvent::PermissionRequested {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            request_id: request_id.clone(),
            kind: kind.clone(),
            prompt: prompt.clone(),
            payload: Some(params.clone()),
        })
        .await?;

        // Approval can take minutes; answer it off the event loop so updates
        // from parallel tool calls keep streaming meanwhile.
        let handler = self.permission_handler.clone();
        let client = self.session.client.clone();
        let mut cancel = self.cancel.clone();
        let open = self.open_permissions.clone();
        open.fetch_add(1, Ordering::SeqCst);
        let permission = PermissionRequest {
            request_id,
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            kind,
            prompt,
            payload: Some(params.clone()),
        };
        tokio::spawn(async move {
            let decision = tokio::select! {
                decision = handler.request_permission(permission) => {
                    decision.unwrap_or(PermissionDecision::Cancel)
                }
                _ = cancel.wait_for(|cancelled| *cancelled) => PermissionDecision::Cancel,
            };
            let response = permission_response(&decision, &params);
            if let Err(error) = client.respond(id, response).await {
                tracing::warn!(%error, "failed to answer ACP permission request");
            }
            open.fetch_sub(1, Ordering::SeqCst);
        });
        Ok(())
    }

    fn resolve_path(&self, params: &Value) -> Result<PathBuf, JsonRpcError> {
        let raw = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_params("path is required"))?;
        let path = Path::new(raw);
        if !path.is_absolute() {
            return Err(invalid_params("path must be absolute"));
        }
        let path = normalize(path);
        if self.runtime_mode != RuntimeMode::FullAccess
            && !path.starts_with(normalize(&self.workspace_root))
        {
            return Err(JsonRpcError {
                code: -32602,
                message: format!(
                    "{} is outside the workspace; full access is required",
                    path.display()
                ),
                data: None,
            });
        }
        Ok(path)
    }

    async fn read_text_file(&self, params: &Value) -> Result<Value, JsonRpcError> {
        let attachment = params
            .get("path")
            .and_then(Value::as_str)
            .map(Path::new)
            .filter(|path| self.attachment_paths.iter().any(|file| file == path));
        let path = match attachment {
            Some(path)
                if tokio::fs::symlink_metadata(path)
                    .await
                    .map_err(io_error)?
                    .is_file() =>
            {
                path.to_path_buf()
            }
            Some(_) => return Err(invalid_params("attachment is not a regular file")),
            None => self.resolve_path(params)?,
        };
        let metadata = tokio::fs::metadata(&path).await.map_err(io_error)?;
        if metadata.len() > MAX_READ_BYTES {
            return Err(invalid_params("file is larger than 8 MiB"));
        }
        let content = tokio::fs::read_to_string(&path).await.map_err(io_error)?;
        let line = params
            .get("line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let limit = params
            .get("limit")
            .and_then(Value::as_u64)
            .map(|limit| limit as usize);
        let content = if line == 1 && limit.is_none() {
            content
        } else {
            content
                .split_inclusive('\n')
                .skip(line - 1)
                .take(limit.unwrap_or(usize::MAX))
                .collect()
        };
        Ok(json!({ "content": content }))
    }

    async fn write_text_file(&self, params: &Value) -> Result<Value, JsonRpcError> {
        let path = self.resolve_path(params)?;
        let content = params
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_params("content is required"))?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(io_error)?;
        }
        tokio::fs::write(&path, content).await.map_err(io_error)?;
        Ok(Value::Null)
    }
}

fn stop_status(
    stop_reason: Option<&str>,
    interrupted: bool,
) -> (TerminalRunStatus, Option<String>) {
    match stop_reason.unwrap_or("end_turn") {
        "end_turn" => (TerminalRunStatus::Completed, None),
        "cancelled" if interrupted => (TerminalRunStatus::Interrupted, None),
        "cancelled" => (TerminalRunStatus::Cancelled, None),
        "max_tokens" => (
            TerminalRunStatus::Failed,
            Some("agent stopped: token limit reached".to_owned()),
        ),
        "max_turn_requests" => (
            TerminalRunStatus::Failed,
            Some("agent stopped: turn request limit reached".to_owned()),
        ),
        "refusal" => (
            TerminalRunStatus::Failed,
            Some("agent refused to continue".to_owned()),
        ),
        other => (
            TerminalRunStatus::Failed,
            Some(format!("agent stopped with unknown reason: {other}")),
        ),
    }
}

fn tool_status(status: Option<&str>) -> TurnItemStatus {
    match status {
        Some("pending") => TurnItemStatus::Pending,
        Some("completed") => TurnItemStatus::Completed,
        Some("failed") => TurnItemStatus::Failed,
        Some("cancelled") => TurnItemStatus::Cancelled,
        _ => TurnItemStatus::Streaming,
    }
}

fn content_text(content: Option<&Value>) -> Option<String> {
    let content = content?;
    match content.get("type").and_then(Value::as_str) {
        Some("text") => content
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_owned),
        Some("resource_link") => content
            .get("uri")
            .and_then(Value::as_str)
            .map(|uri| format!("[{uri}]")),
        _ => None,
    }
}

fn tool_text(content: Option<&Value>) -> Option<String> {
    let blocks = content?.as_array()?;
    let text = blocks
        .iter()
        .filter_map(|block| match block.get("type").and_then(Value::as_str) {
            Some("content") => content_text(block.get("content")),
            Some("diff") => block
                .get("path")
                .and_then(Value::as_str)
                .map(|path| format!("Edited {path}")),
            Some("terminal") => Some("Terminal output".to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(text)
}

fn plan_text(entries: &Value) -> String {
    entries
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .map(|entry| {
                    let mark = match entry.get("status").and_then(Value::as_str) {
                        Some("completed") => "[x]",
                        Some("in_progress") => "[~]",
                        _ => "[ ]",
                    };
                    let content = entry.get("content").and_then(Value::as_str).unwrap_or("");
                    format!("{mark} {content}")
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn option_values(options: &Value) -> impl Iterator<Item = &Value> {
    options.as_array().into_iter().flatten().flat_map(|choice| {
        choice["options"]
            .as_array()
            .map_or_else(|| std::slice::from_ref(choice), Vec::as_slice)
    })
}

fn options(list: Option<&Value>, id_key: &str, name_key: &str) -> Vec<ModelOption> {
    list.into_iter()
        .flat_map(option_values)
        .filter_map(|item| {
            let id = item.get(id_key).and_then(Value::as_str)?;
            let name = item.get(name_key).and_then(Value::as_str).unwrap_or(id);
            Some(ModelOption {
                id: id.to_owned(),
                name: name.to_owned(),
                ..ModelOption::default()
            })
        })
        .collect()
}

fn str_at(value: &Value, pointer: &str) -> Option<String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn auth_hint(init: &Value) -> String {
    let methods = init
        .get("authMethods")
        .and_then(Value::as_array)
        .map(|methods| {
            methods
                .iter()
                .filter_map(|method| {
                    method
                        .get("description")
                        .or_else(|| method.get("name"))
                        .and_then(Value::as_str)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if methods.is_empty() {
        String::new()
    } else {
        format!(" (if the agent needs sign-in: {})", methods.join("; "))
    }
}

fn last_lines(text: &str, count: usize) -> String {
    let lines = text.lines().collect::<Vec<_>>();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            other => normalized.push(other),
        }
    }
    normalized
}

fn invalid_params(message: &str) -> JsonRpcError {
    JsonRpcError {
        code: -32602,
        message: message.to_owned(),
        data: None,
    }
}

fn io_error(error: std::io::Error) -> JsonRpcError {
    JsonRpcError {
        code: -32603,
        message: error.to_string(),
        data: None,
    }
}

fn permission_response(decision: &PermissionDecision, params: &Value) -> Value {
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let preferred: &[&str] = match decision {
        PermissionDecision::Cancel => return json!({"outcome":{"outcome":"cancelled"}}),
        PermissionDecision::Accept => &["allow_once", "allow_always"],
        PermissionDecision::AcceptForSession | PermissionDecision::AcceptAlways => {
            &["allow_always", "allow_once"]
        }
        PermissionDecision::Decline => &["reject_once", "reject_always"],
    };
    let selected = preferred.iter().find_map(|wanted| {
        options
            .iter()
            .find(|option| option.get("kind").and_then(Value::as_str) == Some(wanted))
    });
    match selected
        .and_then(|option| option.get("optionId"))
        .and_then(Value::as_str)
    {
        Some(option_id) => json!({"outcome":{"outcome":"selected","optionId":option_id}}),
        None => json!({"outcome":{"outcome":"cancelled"}}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decline_never_falls_back_to_an_allow_option() {
        let params = json!({"options":[{"optionId":"allow","kind":"allow_once"}]});
        assert_eq!(
            permission_response(&PermissionDecision::Decline, &params),
            json!({"outcome":{"outcome":"cancelled"}})
        );
    }

    #[test]
    fn normalize_removes_parent_traversal() {
        assert_eq!(
            normalize(Path::new("/work/project/../../etc/passwd")),
            PathBuf::from("/etc/passwd")
        );
    }
}
