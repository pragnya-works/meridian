use super::children::session_meta;
use super::config::{Catalog, Discovery, LiveConfig};
use super::grok::{self, Grok};
use super::process::AgentProcess;
use super::settings::{select_model, settle};
use super::wire::{auth_hint, last_lines};
use super::{AcpProviderConfig, AcpSession, TurnSink, opencode};
use crate::ProviderError;
use crate::continuity::SessionMemory;
use crate::driver::{ModelOption, ProviderChanges};
use crate::inbox::refuse;
use meridian_acp::{
    AcpClient, AcpClientEvent, AcpEvents, ClientCapabilities, FsCapabilities, StderrTail,
    spawn_agent_process,
};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::Mutex;

pub(super) struct LaunchProfile {
    pub(super) config: AcpProviderConfig,
    pub(super) catalog: std::sync::Mutex<Catalog>,
    pub(super) discovery: Mutex<()>,
    pub(super) changes: Arc<std::sync::Mutex<Option<ProviderChanges>>>,
    pub(super) fixed_model: Option<FixedModel>,
}

pub(super) struct FixedModel {
    pub(super) model: ModelOption,
    pub(super) discover_reasoning: bool,
    pub(super) _resource: Box<dyn Send + Sync>,
}

const DISCOVERY_WAIT: Duration = Duration::from_secs(5);
const INITIALIZE_WAIT: Duration = Duration::from_secs(60);
pub(super) const OPEN_WAIT: Duration = Duration::from_secs(120);
const GROK_SIGN_IN: &str =
    " (if Grok needs sign-in, run `grok login` in a terminal, then send your message again)";
pub(super) const SETTING_WAIT: Duration = Duration::from_secs(5);
pub(super) const SETTLE_QUIET: Duration = Duration::from_millis(150);
pub(super) const SETTLE_LIMIT: Duration = Duration::from_secs(2);

pub(super) struct Connection {
    pub(super) child: AgentProcess,
    pub(super) grok: Option<Arc<Grok>>,
    pub(super) client: AcpClient,
    pub(super) stderr: StderrTail,
    pub(super) init: Value,
    pub(super) live: Arc<LiveConfig>,
    pub(super) sink: TurnSink,
}

pub(super) struct Launched {
    pub(super) inner: AcpSession,
    pub(super) loads_sessions: bool,
    pub(super) forks_sessions: bool,
    pub(super) auth_hint: String,
}

pub(super) fn failure(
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

impl Connection {
    pub(super) fn meta(&self, base: Value) -> Value {
        match self.grok {
            Some(_) => grok::session_meta(base),
            None => base,
        }
    }

    pub(super) fn sign_in_hint(&self) -> String {
        match self.grok {
            Some(_) => GROK_SIGN_IN.to_owned(),
            None => auth_hint(&self.init),
        }
    }
}

impl LaunchProfile {
    pub(super) fn catalog(&self) -> Catalog {
        self.catalog
            .lock()
            .expect("ACP catalog mutex poisoned")
            .clone()
    }

    pub(super) fn learn(&self, discovery: &Discovery) {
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

    pub(super) async fn connect(self: &Arc<Self>, cwd: &str) -> Result<Connection, ProviderError> {
        let (name, value) = grok::ENABLE_MESSAGES;
        let mut env = vec![(name.to_owned(), value.to_owned())];
        env.extend(self.config.env.iter().cloned());
        let process = match spawn_agent_process(
            &self.config.program,
            &self.config.args,
            Some(PathBuf::from(cwd)),
            &env,
        ) {
            Ok(process) => process,
            Err(error) => return Err(self.spawn_error(cwd, error).await),
        };
        let profile = Arc::downgrade(self);
        let live = Arc::new(LiveConfig::new(move |discovery| {
            if let Some(profile) = profile.upgrade() {
                profile.learn(discovery);
            }
        }));
        let sink = TurnSink::default();
        let dialect = Arc::new(OnceLock::new());
        spawn_pump(
            process.client.clone(),
            process.events,
            sink.clone(),
            live.clone(),
            dialect.clone(),
        );
        let mut child = AgentProcess::new(process.child);
        let capabilities = client_capabilities();
        let initialize =
            process
                .client
                .initialize("meridian", env!("CARGO_PKG_VERSION"), &capabilities);
        let init = match tokio::time::timeout(INITIALIZE_WAIT, initialize).await {
            Ok(Ok(init)) => init,
            outcome => {
                let _ = child.kill().await;
                let error = match outcome {
                    Ok(Err(error)) => error.to_string(),
                    _ => format!("no answer in {} seconds", INITIALIZE_WAIT.as_secs()),
                };
                return Err(failure(
                    &self.config.instance_id,
                    &process.stderr,
                    "initialize failed",
                    error,
                ));
            }
        };
        let grok = Grok::detect(&init).map(Arc::new);
        match &grok {
            Some(grok) => {
                child.exits_on_eof();
                let _ = dialect.set(grok.clone());
            }
            None if grok::is_preset_launch(&self.config.program, &self.config.args) => {
                let _ = child.kill().await;
                return Err(ProviderError::Runtime(format!(
                    "{}: `{}` is not Grok Build. Install it with `curl -fsSL https://x.ai/cli/install.sh | bash`.",
                    self.config.instance_id, self.config.program
                )));
            }
            None => {}
        }
        Ok(Connection {
            child,
            grok,
            client: process.client,
            stderr: process.stderr,
            init,
            live,
            sink,
        })
    }

    pub(super) async fn probe(
        self: &Arc<Self>,
        cwd: &str,
        model: Option<&str>,
    ) -> Result<Discovery, ProviderError> {
        let mut connection = self.connect(cwd).await?;
        let name = self.config.instance_id.as_str();
        let mut opened = None;
        let result = async {
            let meta = connection.meta(Value::Null);
            let mut created = connection
                .client
                .session_new(cwd, self.config.mcp_servers.clone(), meta)
                .await
                .map_err(|error| {
                    let hint = connection.sign_in_hint();
                    failure(
                        name,
                        &connection.stderr,
                        "session/new failed",
                        format!("{error}{hint}"),
                    )
                })?;
            opened = Some(created.session_id.clone());
            if let Some(grok) = &connection.grok {
                grok.session_opened(&mut created.result);
            }
            let session_id = created.session_id.as_str();
            let live = &connection.live;
            live.update(session_id, |discovery| {
                discovery.apply_session(&created.result, created.seq)
            });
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
        if let (Some(_), Some(session_id)) = (&connection.grok, &opened) {
            grok::delete_session(&connection.client, session_id, cwd).await;
        }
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

    pub(super) fn mcp_servers(&self, offered: &[Value]) -> Value {
        let configured = self.config.mcp_servers.as_array().cloned();
        let mut servers = configured.unwrap_or_default();
        servers.extend_from_slice(offered);
        Value::Array(servers)
    }

    async fn spawn_error(&self, cwd: &str, error: std::io::Error) -> ProviderError {
        use std::io::ErrorKind::{NotADirectory, NotFound, PermissionDenied};

        if matches!(error.kind(), NotFound | NotADirectory | PermissionDenied) {
            let message = match tokio::fs::metadata(cwd).await {
                Err(err) if err.kind() == NotFound => Some(format!(
                    "Can’t find the project folder “{cwd}”. Restore it or choose another project."
                )),
                Err(err) if err.kind() == PermissionDenied => Some(format!(
                    "Can’t access the project folder “{cwd}”. Check its permissions or choose another project."
                )),
                Ok(meta) if !meta.is_dir() => Some(format!(
                    "“{cwd}” is no longer a folder. Choose another project."
                )),
                Err(err) if err.kind() == NotADirectory => Some(format!(
                    "The project path “{cwd}” contains a file where a folder was expected. Choose another project."
                )),
                _ => None,
            };
            if let Some(message) = message {
                return ProviderError::Workspace(message);
            }
        }
        ProviderError::Runtime(format!(
            "{}: failed to start `{}`: {error}",
            self.config.instance_id, self.config.program
        ))
    }

    pub(super) async fn create_session(
        &self,
        launched: Launched,
    ) -> Result<AcpSession, ProviderError> {
        let Launched {
            inner: mut session,
            auth_hint,
            ..
        } = launched;
        let opening = session.client.session_new(
            &session.cwd,
            session.mcp_servers.clone(),
            session.meta(session_meta()),
        );
        let mut created = tokio::time::timeout(OPEN_WAIT, opening)
            .await
            .map_err(|_| {
                let waited = format!("no answer in {} seconds", OPEN_WAIT.as_secs());
                session.failure("session/new failed", waited)
            })?
            .map_err(|error| {
                session.failure("session/new failed", format!("{error}{auth_hint}"))
            })?;
        if let Some(grok) = &session.grok {
            grok.session_opened(&mut created.result);
        }
        session.session_id = created.session_id;
        session.live.update(&session.session_id, |discovery| {
            discovery.apply_session(&created.result, created.seq)
        });
        settle(&session.live, &session.session_id).await;
        if let Some(grok) = &session.grok {
            grok.listen();
        }
        Ok(session)
    }

    pub(super) async fn launch(
        self: &Arc<Self>,
        cwd: String,
        mcp_servers: Value,
    ) -> Result<Launched, ProviderError> {
        let connection = self.connect(&cwd).await?;
        let init = &connection.init;
        let loads_sessions =
            init.pointer("/agentCapabilities/loadSession") == Some(&Value::Bool(true));
        let forks_sessions = init
            .pointer("/agentCapabilities/sessionCapabilities/fork")
            .is_some_and(Value::is_object);
        let auth_hint = connection.sign_in_hint();
        let mut session = AcpSession {
            profile: self.clone(),
            cwd,
            client: connection.client,
            session_id: String::new(),
            agent_name: self.config.instance_id.clone(),
            opencode: init["agentInfo"]["name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("opencode")),
            grok: connection.grok.clone(),
            images: init
                .pointer("/agentCapabilities/promptCapabilities/image")
                .and_then(Value::as_bool)
                == Some(true),
            memory: SessionMemory::default(),
            mcp_servers,
            native_steering: init.pointer("/_meta/steering/supported") == Some(&json!(true)),
            turn_lock: Mutex::new(()),
            sink: connection.sink,
            active: std::sync::Mutex::new(None),
            child: Mutex::new(connection.child),
            stderr: connection.stderr,
            live: connection.live,
            settings: Mutex::default(),
            children: Default::default(),
        };
        if let Some(name) = init
            .pointer("/agentInfo/title")
            .or_else(|| init.pointer("/agentInfo/name"))
            .and_then(Value::as_str)
        {
            session.agent_name = format!("{} ({name})", self.config.instance_id);
        }
        Ok(Launched {
            inner: session,
            loads_sessions,
            forks_sessions,
            auth_hint,
        })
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
        subagents: Some(Default::default()),
        session: Some(Default::default()),
        meta: Some(json!({ (opencode::CAPABILITY): true })),
    }
}

fn spawn_pump(
    client: AcpClient,
    mut events: AcpEvents,
    sink: TurnSink,
    live: Arc<LiveConfig>,
    dialect: Arc<OnceLock<Arc<Grok>>>,
) {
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
            if let Some(event) = unrouted {
                if let Some(grok) = dialect.get() {
                    grok.keep_late(&event);
                }
                refuse(&client, event).await;
            }
        }
    });
}

impl LaunchProfile {
    pub(super) async fn list_models(
        self: &Arc<Self>,
        cwd: &str,
    ) -> Result<Vec<ModelOption>, ProviderError> {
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
