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

mod config;
use config::{Catalog, Discovery, LiveConfig, Setting};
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
    AssistantStream, IsolatedPrompt, ModelOption, PermissionRequest, ProviderAttachment,
    ProviderCapabilities, ProviderChanges, ProviderDescriptor, ProviderDriver, ProviderError,
    ProviderEvent, ProviderTurnRequest, SteerDelivery, auto_approves, turn_cwd,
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
    catalog: std::sync::Mutex<Catalog>,
    /// One discovery session at a time; the others wait for its result.
    discovery: Mutex<()>,
    /// Shared with profiles that replace this one, so clients keep hearing
    /// about changes.
    changes: Arc<std::sync::Mutex<Option<ProviderChanges>>>,
    fixed_model: Option<FixedModel>,
}

struct FixedModel {
    model: ModelOption,
    discover_reasoning: bool,
    _resource: Box<dyn Send + Sync>,
}

type TurnSink = Arc<std::sync::Mutex<Option<mpsc::UnboundedSender<AcpClientEvent>>>>;

/// How long discovery waits for an agent to report models or reasoning levels
/// after its session starts.
const DISCOVERY_WAIT: Duration = Duration::from_secs(5);
/// How long a turn waits for the agent to report the settings it asks for.
const SETTING_WAIT: Duration = Duration::from_secs(5);
/// Settings are complete once the agent has reported nothing new for this long.
const SETTLE_QUIET: Duration = Duration::from_millis(150);
/// The longest an agent that keeps reporting can delay a session.
const SETTLE_LIMIT: Duration = Duration::from_secs(2);

/// An agent process whose events are being read.
struct Connection {
    child: Child,
    client: AcpClient,
    stderr: StderrTail,
    init: Value,
    live: Arc<LiveConfig>,
    sink: TurnSink,
}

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
    live: Arc<LiveConfig>,
    settings: Mutex<SessionSettings>,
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

/// The values a session started with, which a thread returns to when it
/// stops asking for others. Each follows what the agent reports until
/// Meridian first changes that setting.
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
    fn failure(&self, context: &str, error: impl std::fmt::Display) -> ProviderError {
        failure(&self.agent_name, &self.stderr, context, error)
    }

    fn discovery(&self) -> Discovery {
        self.live.get(&self.session_id)
    }
}

fn failure(
    agent_name: &str,
    stderr: &StderrTail,
    context: &str,
    error: impl std::fmt::Display,
) -> ProviderError {
    let stderr = stderr.snapshot();
    let detail = if stderr.is_empty() {
        String::new()
    } else {
        format!("\nagent stderr:\n{}", last_lines(&stderr, 20))
    };
    ProviderError::Runtime(format!("{agent_name}: {context}: {error}{detail}"))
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
                catalog: std::sync::Mutex::default(),
                discovery: Mutex::new(()),
                changes: Arc::default(),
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
    fn catalog(&self) -> Catalog {
        self.catalog
            .lock()
            .expect("ACP catalog mutex poisoned")
            .clone()
    }

    /// Merges what a session reported into the catalog and tells clients
    /// when that changes what they show.
    fn learn(&self, discovery: &Discovery) {
        let changed = self
            .catalog
            .lock()
            .expect("ACP catalog mutex poisoned")
            .learn(discovery);
        if changed
            && let Some(changes) = self
                .changes
                .lock()
                .expect("ACP changes mutex poisoned")
                .as_ref()
        {
            changes.notify();
        }
    }

    /// Starts the agent and its event pump, and negotiates the protocol.
    async fn connect(self: &Arc<Self>, cwd: &str) -> Result<Connection, ProviderError> {
        let process = spawn_process(
            &self.config.program,
            &self.config.args,
            Some(PathBuf::from(cwd)),
            &self.config.env,
        )
        .map_err(|error| self.spawn_error(error))?;
        let profile = Arc::downgrade(self);
        let live = Arc::new(LiveConfig::new(move |discovery| {
            if let Some(profile) = profile.upgrade() {
                profile.learn(discovery);
            }
        }));
        let sink = TurnSink::default();
        spawn_pump(
            process.client.clone(),
            process.events,
            sink.clone(),
            live.clone(),
        );
        let mut child = process.child;
        let init = match process
            .client
            .initialize(
                "meridian",
                env!("CARGO_PKG_VERSION"),
                &client_capabilities(),
            )
            .await
        {
            Ok(init) => init,
            Err(error) => {
                let _ = child.kill().await;
                return Err(failure(
                    &self.config.instance_id,
                    &process.stderr,
                    "initialize failed",
                    error,
                ));
            }
        };
        Ok(Connection {
            child,
            client: process.client,
            stderr: process.stderr,
            init,
            live,
            sink,
        })
    }

    /// Starts the agent just long enough to read its session options.
    async fn probe(
        self: &Arc<Self>,
        cwd: &str,
        model: Option<&str>,
    ) -> Result<Discovery, ProviderError> {
        let mut connection = self.connect(cwd).await?;
        let name = self.config.instance_id.as_str();
        let result = async {
            let created = connection
                .client
                .session_new(cwd, self.config.mcp_servers.clone())
                .await
                .map_err(|error| {
                    let hint = auth_hint(&connection.init);
                    failure(
                        name,
                        &connection.stderr,
                        "session/new failed",
                        format!("{error}{hint}"),
                    )
                })?;
            let session_id = created.session_id.as_str();
            let live = &connection.live;
            live.update(session_id, |discovery| {
                discovery.apply_session(&created.result, created.seq)
            });
            // Agents may report their settings after the session reply.
            let reported = |discovery: &Discovery| match model {
                Some(model) => discovery.offers_model(model),
                None => discovery.has_models() || discovery.reasoning().is_some(),
            };
            live.wait_until(
                session_id,
                tokio::time::Instant::now() + DISCOVERY_WAIT,
                reported,
            )
            .await;
            settle(live, session_id).await;
            if let Some(model) = model
                && live.read(session_id, Discovery::current_model).as_deref() != Some(model)
            {
                if !live.read(session_id, |discovery| discovery.offers_model(model)) {
                    return Err(ProviderError::Runtime(format!(
                        "{name} does not offer the model {model}."
                    )));
                }
                select_model(&connection.client, live, session_id, model).await?;
                live.settle(SETTLE_QUIET, tokio::time::Instant::now() + SETTLE_LIMIT)
                    .await;
            }
            Ok(live.get(session_id))
        };
        let result = tokio::time::timeout(std::time::Duration::from_secs(20), result).await;
        let _ = connection.child.kill().await;
        let discovery = result.map_err(|_| {
            ProviderError::Runtime(format!("{name} did not report its models in time."))
        })??;
        if model.is_none() {
            self.catalog
                .lock()
                .expect("ACP catalog mutex poisoned")
                .probed = true;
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
        let connection = self.connect(&cwd).await?;
        let init = &connection.init;
        let mut session = AcpSession {
            profile: self.clone(),
            cwd,
            client: connection.client,
            session_id: String::new(),
            agent_name: self.config.instance_id.clone(),
            opencode: init["agentInfo"]["name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("opencode")),
            images: init
                .pointer("/agentCapabilities/promptCapabilities/image")
                .and_then(Value::as_bool)
                == Some(true),
            native_steering: init.pointer("/_meta/steering/supported") == Some(&json!(true)),
            turn_lock: Mutex::new(()),
            sink: connection.sink,
            active: std::sync::Mutex::new(None),
            child: Mutex::new(connection.child),
            stderr: connection.stderr,
            live: connection.live,
            settings: Mutex::default(),
        };
        if let Some(name) = init
            .pointer("/agentInfo/title")
            .or_else(|| init.pointer("/agentInfo/name"))
            .and_then(Value::as_str)
        {
            session.agent_name = format!("{} ({name})", self.config.instance_id);
        }
        if let Some(id) = resume {
            // The loaded session keeps the choices of its earlier runs, so
            // none of its values are the agent's defaults. Mark it before the
            // replayed history arrives.
            session.live.update(id, |discovery| {
                discovery.chosen = true;
                false
            });
            // No turn is running, so the replayed history is dropped: Meridian
            // already has it. The reply waits until the pump has taken it.
            let loaded = session
                .client
                .session_load(id, &session.cwd, self.config.mcp_servers.clone())
                .await
                .map_err(|error| session.failure("session/load failed", error))?;
            session.session_id = id.to_owned();
            session.live.update(id, |discovery| {
                discovery.apply_session(&loaded.value, loaded.seq)
            });
        } else {
            let created = session
                .client
                .session_new(&session.cwd, self.config.mcp_servers.clone())
                .await
                .map_err(|error| {
                    let hint = auth_hint(init);
                    session.failure("session/new failed", format!("{error}{hint}"))
                })?;
            session.session_id = created.session_id;
            session.live.update(&session.session_id, |discovery| {
                discovery.apply_session(&created.result, created.seq)
            });
        }
        // Agents may report settings after the reply; read them once they stop.
        settle(&session.live, &session.session_id).await;
        Ok(session)
    }

    async fn apply_settings(
        &self,
        session: &AcpSession,
        request: &ProviderTurnRequest,
    ) -> Result<(), ProviderError> {
        let mut settings = session.settings.lock().await;
        let live = &session.live;
        let session_id = session.session_id.as_str();
        let selection = &request.thread.model_selection;
        let wait = tokio::time::Instant::now() + SETTING_WAIT;
        let asked_model = self
            .fixed_model
            .as_ref()
            .map(|fixed| fixed.model.id.as_str())
            .or(selection.model.as_deref());
        // Settings this turn asks for may still be on their way from the agent.
        if asked_model.is_some() {
            live.wait_until(session_id, wait, Discovery::has_models)
                .await;
        }
        let discovery = session.discovery();
        if !settings.model_chosen {
            settings.default_model = discovery.current_model();
        }
        if !settings.effort_chosen {
            settings.default_effort = discovery
                .reasoning()
                .and_then(|control| control.default_value(self.fixed_model.is_some()));
        }
        if !settings.mode_chosen {
            settings.default_mode = discovery.current_mode();
        }
        if let Some(FixedModel { model, .. }) = &self.fixed_model
            && (discovery.current_model().as_deref() != Some(model.id.as_str())
                || selection.model.as_deref().is_some_and(|id| id != model.id))
        {
            return Err(ProviderError::Runtime(
                "The coding agent did not select the configured model. Custom models require OpenCode 2.x."
                    .into(),
            ));
        }
        let wanted_model = selection.model.clone().or_else(|| {
            matches!(discovery.model_setting(), Setting::Config(_))
                .then(|| settings.default_model.clone())
                .flatten()
        });
        if let Some(model) = wanted_model.as_deref()
            && discovery.current_model().as_deref() != Some(model)
        {
            if discovery.offers_model(model) {
                select_model(&session.client, live, session_id, model)
                    .await
                    .map_err(|error| session.failure("model switch failed", error))?;
                settings.model_chosen = true;
                settings.default_effort = session
                    .discovery()
                    .reasoning()
                    .and_then(|control| control.current);
            } else if selection.model.is_some() {
                return Err(ProviderError::Runtime(format!(
                    "{} does not offer the model {model}. Choose another model.",
                    session.agent_name
                )));
            }
        }

        let discovery = session.discovery();
        let wanted_mode = match request.thread.interaction_mode {
            InteractionMode::Plan => discovery.plan_mode(),
            InteractionMode::Default => settings.default_mode.clone(),
        };
        if let Some(mode) = wanted_mode
            && discovery.current_mode().as_deref() != Some(mode.as_str())
        {
            let setting = discovery.mode_setting();
            let value = json!(mode);
            let result = match setting {
                Setting::Config(id) => {
                    session
                        .client
                        .set_config_option(session_id, id, value.clone())
                        .await
                }
                _ => session.client.set_mode(session_id, &mode).await,
            };
            match result {
                Ok(reply) => {
                    settings.mode_chosen = true;
                    live.update(session_id, |discovery| {
                        discovery.apply_reply(setting, &value, &reply);
                        true
                    });
                }
                Err(error) => tracing::warn!(%error, mode, "ACP mode switch failed"),
            }
        }

        let wanted_effort = selection
            .options
            .get("effort")
            .or_else(|| selection.options.get("reasoningEffort"))
            .and_then(Value::as_str);
        if wanted_effort.is_some() {
            live.wait_until(session_id, wait, |discovery| {
                discovery.reasoning().is_some()
            })
            .await;
        }
        let reasoning = session.discovery().reasoning();
        let wanted_effort = wanted_effort.filter(|wanted| {
            self.fixed_model.is_none()
                || reasoning
                    .as_ref()
                    .is_some_and(|control| control.offers(wanted))
        });
        let Some(target) = wanted_effort
            .or(settings.default_effort.as_deref())
            .map(str::to_owned)
        else {
            return Ok(());
        };
        let Some(control) = reasoning.filter(|control| control.offers(&target)) else {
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
        let value = control.wire_value(&target);
        let reply = session
            .client
            .set_config_option(session_id, &control.id, value.clone())
            .await
            .map_err(|error| session.failure("reasoning setting failed", error))?;
        settings.effort_chosen = true;
        live.update(session_id, |discovery| {
            discovery.chosen = true;
            discovery.apply_reply(Setting::Config(&control.id), &value, &reply);
            true
        });
        Ok(())
    }
}

/// Waits for the agent's burst of setting reports to end. The session's
/// current values then count as the agent's defaults.
async fn settle(live: &LiveConfig, session_id: &str) {
    live.settle(SETTLE_QUIET, tokio::time::Instant::now() + SETTLE_LIMIT)
        .await;
    live.update(session_id, |discovery| {
        !std::mem::replace(&mut discovery.settled, true)
    });
}

/// Switches the session's model the way the agent advertised it.
async fn select_model(
    client: &AcpClient,
    live: &LiveConfig,
    session_id: &str,
    model: &str,
) -> Result<(), ProviderError> {
    let config_id = live.read(session_id, |discovery| match discovery.model_setting() {
        Setting::Config(id) => Some(id.to_owned()),
        _ => None,
    });
    let reply = match &config_id {
        Some(id) => client.set_config_option(session_id, id, json!(model)).await,
        None => client.set_model(session_id, model).await,
    }
    .map_err(|error| ProviderError::Runtime(format!("ACP model switch failed: {error}")))?;
    let setting = config_id
        .as_deref()
        .map_or(Setting::LegacyModel, Setting::Config);
    live.update(session_id, |discovery| {
        discovery.chosen = true;
        discovery.apply_reply(setting, &json!(model), &reply);
        true
    });
    Ok(())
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

/// Reads the agent's events for the life of its process. Setting reports are
/// applied whether or not a turn is running; everything is then passed to the
/// running turn, and agent requests with no turn to answer them are refused.
fn spawn_pump(client: AcpClient, mut events: AcpEvents, sink: TurnSink, live: Arc<LiveConfig>) {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            match &event {
                AcpClientEvent::Notification {
                    method,
                    params,
                    seq,
                    ..
                } if method == "session/update" => {
                    if let Some(session_id) = params.get("sessionId").and_then(Value::as_str) {
                        live.update(session_id, |discovery| {
                            discovery.apply_update(&params["update"], *seq)
                        });
                    }
                }
                AcpClientEvent::Closed { .. } => live.close(),
                _ => {}
            }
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
        let catalog = profile.catalog();
        ProviderDescriptor {
            instance_id: self.instance_id.clone(),
            display_name: profile.config.display_name.clone(),
            driver: "acp".to_owned(),
            capabilities: ProviderCapabilities {
                interrupt: true,
                steer: true,
                approvals: true,
                plan_mode: catalog.plan_mode().is_some(),
                model_selection: profile.fixed_model.is_some() || !catalog.models.is_empty(),
                reasoning: true,
                reasoning_effort: catalog.reasoning.is_some(),
                // ACP has no completion API. Meridian uses a fresh session only
                // when the agent advertises a plan/read-only mode that can be
                // enforced for the isolated prompt.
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

    async fn answer_isolated_prompt(
        &self,
        request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        let profile = self.profile();
        let Some(plan_mode) = profile.catalog().plan_mode() else {
            return Ok(None);
        };
        // ACP has no lightweight completion endpoint. Run the isolated prompt
        // in a disposable directory, with MCP servers disabled and plan mode
        // enforced, so quoted conversation text cannot turn into file writes
        // or command execution through a prompt-injection attack.
        let directory = tempfile::Builder::new()
            .prefix("meridian-prompt-")
            .tempdir()
            .map_err(|error| {
                ProviderError::Runtime(format!("isolated prompt workspace failed: {error}"))
            })?;
        let cwd = directory.path().to_string_lossy().into_owned();
        let mut connection = profile.connect(&cwd).await?;
        let (events_tx, mut events) = mpsc::unbounded_channel();
        *connection.sink.lock().expect("ACP sink mutex poisoned") = Some(events_tx);
        let client = connection.client.clone();
        let live = connection.live.clone();
        let stderr = connection.stderr.clone();
        let agent_name = profile.config.instance_id.clone();
        let failure = |context: &str, error: &dyn std::fmt::Display| {
            failure(&agent_name, &stderr, context, error)
        };
        let result = async {
            let created = client
                .session_new(&cwd, json!([]))
                .await
                .map_err(|error| failure("isolated prompt session/new failed", &error))?;
            let session_id = created.session_id;
            live.update(&session_id, |discovery| {
                discovery.apply_session(&created.result, created.seq)
            });
            let wanted_model = profile
                .fixed_model
                .as_ref()
                .map(|fixed| fixed.model.id.as_str())
                .or(request.thread.model_selection.model.as_deref());
            if wanted_model.is_some() {
                live.wait_until(
                    &session_id,
                    tokio::time::Instant::now() + SETTING_WAIT,
                    Discovery::has_models,
                )
                .await;
            }
            settle(&live, &session_id).await;
            let discovery = live.get(&session_id);
            if let Some(model) = wanted_model
                && discovery.current_model().as_deref() != Some(model)
                && discovery.offers_model(model)
            {
                select_model(&client, &live, &session_id, model)
                    .await
                    .map_err(|error| failure("isolated prompt model switch failed", &error))?;
            }
            let discovery = live.get(&session_id);
            let mode_result = match discovery.mode_setting() {
                Setting::Config(config_id) => {
                    client
                        .set_config_option(&session_id, config_id, json!(plan_mode))
                        .await
                }
                _ => client.set_mode(&session_id, &plan_mode).await,
            };
            mode_result.map_err(|error| failure("isolated prompt plan mode failed", &error))?;
            if let Some(control) = discovery.reasoning() {
                let cheap = ["low", "minimal", "false"]
                    .into_iter()
                    .find(|wanted| control.offers(wanted));
                if let Some(cheap) = cheap {
                    live.update(&session_id, |discovery| {
                        discovery.chosen = true;
                        false
                    });
                    let _ = client
                        .set_config_option(&session_id, &control.id, control.wire_value(cheap))
                        .await;
                }
            }
            let prompt = json!([{ "type": "text", "text": request.prompt }]);
            let pending = client
                .start_ordered_prompt(&session_id, prompt)
                .await
                .map_err(|error| failure("isolated prompt session/prompt failed", &error))?;
            let response = pending.response();
            tokio::pin!(response);
            let mut output = String::new();
            let mut cancel_sent = false;
            loop {
                tokio::select! {
                    biased;
                    event = events.recv() => {
                        let Some(event) = event else {
                            return Err(failure("isolated prompt agent transport closed", &"event stream ended"));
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
                                            && request.limit.reached(&output)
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
                                    message: format!("isolated prompts cannot use {method}"),
                                    data: None,
                                }).await;
                            }
                            AcpClientEvent::Closed { reason } => {
                                return Err(failure("isolated prompt agent transport closed", &reason));
                            }
                            AcpClientEvent::Malformed { .. } | AcpClientEvent::Notification { .. } => {}
                        }
                    }
                    result = &mut response => {
                        let result = result.map_err(|error| failure("isolated prompt session/prompt failed", &error))?;
                        let reason = result.get("stopReason").and_then(Value::as_str).unwrap_or("");
                        let text = output.trim().to_owned();
                        return if text.is_empty() {
                            if reason == "cancelled" {
                                Ok(None)
                            } else {
                                Err(failure("isolated prompt returned no text", &reason))
                            }
                        } else {
                            Ok(Some(text))
                        };
                    }
                }
            }
        }
        .await;
        let _ = connection.child.kill().await;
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
    async fn list_models(self: &Arc<Self>, cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        let catalog = self.discovered_catalog(cwd).await?;
        let Some(fixed) = &self.fixed_model else {
            return Ok(catalog.options());
        };
        let mut model = fixed.model.clone();
        if fixed.discover_reasoning {
            let control = catalog
                .reasoning
                .filter(|_| catalog.default_model.as_deref() == Some(model.id.as_str()))
                .ok_or_else(|| {
                    ProviderError::Runtime(
                        "The coding agent did not advertise reasoning choices for the configured model."
                            .into(),
                    )
                })?;
            model.default_reasoning_effort = control.default_value(true);
            model.reasoning_efforts = control.choices;
        }
        Ok(vec![model])
    }

    /// The catalog, after a discovery session when no session has reported
    /// models yet and none has looked.
    async fn discovered_catalog(self: &Arc<Self>, cwd: &str) -> Result<Catalog, ProviderError> {
        let unknown = |catalog: &Catalog| !catalog.knows_models() && !catalog.probed;
        if unknown(&self.catalog()) {
            let _discovery = self.discovery.lock().await;
            if unknown(&self.catalog()) {
                self.probe(cwd, None).await?;
            }
        }
        Ok(self.catalog())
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
                ..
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
            // The pump applied them before passing the update on.
            Some("config_option_update" | "current_mode_update") => Ok(()),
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

    #[expect(clippy::too_many_arguments, reason = "wire fields")]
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
