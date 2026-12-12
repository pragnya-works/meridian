//! Session settings an ACP agent reports: models, modes and reasoning levels.
//!
//! An agent reports them in its `session/new` and `session/load` replies, in
//! replies to setting changes, and in `session/update` notifications that may
//! arrive at any time, including after the session reply. Kiro, for example,
//! replies to `session/new` with no model setting and sends its model list in a
//! `config_option_update` a moment later. Each report is kept with its position
//! in the agent's output, so a report handled late never replaces a newer one.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use meridian_acp::Sequenced;
use serde_json::Value;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::{ModelOption, ReasoningEffortOption};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ReasoningControl {
    pub id: String,
    pub choices: Vec<ReasoningEffortOption>,
    pub current: Option<String>,
    pub boolean: bool,
}

impl ReasoningControl {
    pub fn default_value(&self, fixed_model: bool) -> Option<String> {
        if fixed_model && self.choices.iter().any(|choice| choice.id == "default") {
            Some("default".into())
        } else {
            self.current.clone()
        }
    }

    pub fn offers(&self, level: &str) -> bool {
        self.choices.iter().any(|choice| choice.id == level)
    }

    /// The value `session/set_config_option` takes for `level`.
    pub fn wire_value(&self, level: &str) -> Value {
        if self.boolean {
            Value::Bool(level == "true")
        } else {
            Value::String(level.to_owned())
        }
    }

    fn from_config(config: &[Value]) -> Option<Self> {
        let option = config.iter().find(|option| is_reasoning(option))?;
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

fn is_reasoning(option: &Value) -> bool {
    matches!(
        option["category"].as_str(),
        Some("thought_level" | "thinking")
    )
}

/// Which setting a `session/set_*` request changed.
#[derive(Clone, Copy, Debug)]
pub(super) enum Setting<'a> {
    /// A `configOptions` entry, set with `session/set_config_option`.
    Config(&'a str),
    /// The model, set with `session/set_model`.
    LegacyModel,
    /// The mode, set with `session/set_mode`.
    LegacyMode,
}

/// Everything one session has reported, each source with the position of the
/// message it came from.
#[derive(Clone, Debug, Default)]
pub(super) struct Discovery {
    /// The latest complete `configOptions` list.
    config: Vec<Value>,
    config_seq: u64,
    /// The `models` field of the session API that predates config options.
    legacy_models: Vec<ModelOption>,
    legacy_current_model: Option<String>,
    models_seq: u64,
    /// The `modes` field of the same older API.
    legacy_modes: Vec<String>,
    legacy_current_mode: Option<String>,
    modes_seq: u64,
    /// Meridian chose this session's model or reasoning level, or the session
    /// carries choices from an earlier run, so its current values are not the
    /// agent's defaults.
    pub chosen: bool,
    /// The agent's first burst of reports is over, so its current values
    /// are complete.
    pub settled: bool,
}

impl Discovery {
    /// Applies a `session/new` or `session/load` reply.
    pub fn apply_session(&mut self, result: &Value, seq: u64) -> bool {
        let mut changed = false;
        if let Some(models) = result.get("models").filter(|models| models.is_object())
            && seq > self.models_seq
        {
            self.models_seq = seq;
            self.legacy_models = options(models.get("availableModels"), "modelId", "name");
            self.legacy_current_model = str_at(models, "/currentModelId");
            changed = true;
        }
        if let Some(modes) = result.get("modes").filter(|modes| modes.is_object())
            && seq > self.modes_seq
        {
            self.modes_seq = seq;
            self.legacy_modes = options(modes.get("availableModes"), "id", "name")
                .into_iter()
                .map(|mode| mode.id)
                .collect();
            self.legacy_current_mode = str_at(modes, "/currentModeId");
            changed = true;
        }
        if let Some(config) = result.get("configOptions") {
            changed |= self.apply_config(config, seq);
        }
        changed
    }

    /// Applies one `session/update`. Updates that carry no settings are ignored.
    pub fn apply_update(&mut self, update: &Value, seq: u64) -> bool {
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("config_option_update") => self.apply_config(&update["configOptions"], seq),
            Some("current_mode_update") if seq > self.modes_seq => {
                let Some(mode) = str_at(update, "/currentModeId") else {
                    return false;
                };
                self.modes_seq = seq;
                self.legacy_current_mode = Some(mode);
                true
            }
            _ => false,
        }
    }

    /// Applies the reply to a request that set `setting` to `value`.
    ///
    /// The protocol requires a complete `configOptions` list in the reply to
    /// `session/set_config_option`, and that list is authoritative. When a
    /// reply has none, Meridian records the value it set itself. A config
    /// report the agent sent while it handled the request is taken as the
    /// state after the change, and anything sent before the request is stale.
    pub fn apply_reply(&mut self, setting: Setting<'_>, value: &Value, reply: &Sequenced) {
        if self.apply_config(&reply.value["configOptions"], reply.seq) {
            if let Setting::LegacyModel = setting {
                self.set_legacy_model(value, reply.seq);
            } else if let Setting::LegacyMode = setting {
                self.set_legacy_mode(value, reply.seq);
            }
            return;
        }
        let reported_during = self.config_seq > reply.sent_after;
        let switches_model = match setting {
            Setting::Config(id) if reply.seq > self.config_seq => {
                self.config_seq = self.config_seq.max(reply.sent_after);
                let model = self.model_option().is_some_and(|option| option["id"] == id);
                if let Some(option) = self.config.iter_mut().find(|option| option["id"] == id) {
                    option["currentValue"] = value.clone();
                }
                model
            }
            Setting::LegacyModel => self.set_legacy_model(value, reply.seq),
            Setting::LegacyMode => {
                self.set_legacy_mode(value, reply.seq);
                false
            }
            Setting::Config(_) => false,
        };
        // The levels one model offered cannot be reused for another.
        if switches_model && !reported_during {
            self.config_seq = self.config_seq.max(reply.sent_after);
            self.config.retain(|option| !is_reasoning(option));
        }
    }

    fn set_legacy_model(&mut self, value: &Value, seq: u64) -> bool {
        if seq <= self.models_seq {
            return false;
        }
        self.models_seq = seq;
        self.legacy_current_model = value.as_str().map(str::to_owned);
        true
    }

    fn set_legacy_mode(&mut self, value: &Value, seq: u64) {
        if seq > self.modes_seq {
            self.modes_seq = seq;
            self.legacy_current_mode = value.as_str().map(str::to_owned);
        }
    }

    fn apply_config(&mut self, config: &Value, seq: u64) -> bool {
        let Some(config) = config.as_array() else {
            return false;
        };
        if seq <= self.config_seq {
            return false;
        }
        self.config_seq = seq;
        self.config = config.clone();
        true
    }

    /// The first option of `category`, as the protocol ranks options by order.
    /// An option without a category counts when its id names the setting.
    fn config_option(&self, category: &str) -> Option<&Value> {
        self.config
            .iter()
            .find(|option| option["category"] == category)
            .or_else(|| {
                self.config
                    .iter()
                    .find(|option| option.get("category").is_none() && option["id"] == category)
            })
            .filter(|option| option["type"] == "select")
    }

    fn model_option(&self) -> Option<&Value> {
        self.config_option("model")
    }

    fn mode_option(&self) -> Option<&Value> {
        self.config_option("mode")
    }

    /// Config options supersede the older fields when an agent sends both.
    pub fn models(&self) -> Vec<ModelOption> {
        match self.model_option() {
            Some(option) => options(option.get("options"), "value", "name"),
            None => self.legacy_models.clone(),
        }
    }

    pub fn current_model(&self) -> Option<String> {
        match self.model_option() {
            Some(option) => str_at(option, "/currentValue"),
            None => self.legacy_current_model.clone(),
        }
    }

    pub fn offers_model(&self, model: &str) -> bool {
        self.models().iter().any(|option| option.id == model)
    }

    pub fn has_models(&self) -> bool {
        self.model_option().is_some() || !self.legacy_models.is_empty()
    }

    /// The config option that selects the model, or `None` when the agent
    /// takes `session/set_model`.
    pub fn model_setting(&self) -> Setting<'_> {
        self.model_option()
            .and_then(|option| option["id"].as_str())
            .map_or(Setting::LegacyModel, Setting::Config)
    }

    pub fn modes(&self) -> Vec<String> {
        match self.mode_option() {
            Some(option) => options(option.get("options"), "value", "name")
                .into_iter()
                .map(|mode| mode.id)
                .collect(),
            None => self.legacy_modes.clone(),
        }
    }

    pub fn current_mode(&self) -> Option<String> {
        match self.mode_option() {
            Some(option) => str_at(option, "/currentValue"),
            None => self.legacy_current_mode.clone(),
        }
    }

    pub fn mode_setting(&self) -> Setting<'_> {
        self.mode_option()
            .and_then(|option| option["id"].as_str())
            .map_or(Setting::LegacyMode, Setting::Config)
    }

    pub fn plan_mode(&self) -> Option<String> {
        plan_mode(&self.modes())
    }

    pub fn reasoning(&self) -> Option<ReasoningControl> {
        ReasoningControl::from_config(&self.config)
    }
}

fn plan_mode(modes: &[String]) -> Option<String> {
    modes
        .iter()
        .find(|id| id.as_str() == "plan")
        .or_else(|| modes.iter().find(|id| id.contains("plan")))
        .cloned()
}

/// What an agent offers, merged from every session it has reported to.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Catalog {
    pub models: Vec<ModelOption>,
    /// The model a session starts with.
    pub default_model: Option<String>,
    pub modes: Vec<String>,
    /// Reasoning levels of the default model.
    pub reasoning: Option<ReasoningControl>,
    /// A discovery session ran to the end, so whatever is missing here the
    /// agent does not offer.
    pub probed: bool,
}

impl Catalog {
    /// The catalog of one session, for a model chosen in it.
    pub fn of(discovery: &Discovery) -> Self {
        Self {
            models: discovery.models(),
            default_model: discovery.current_model(),
            modes: discovery.modes(),
            reasoning: discovery.reasoning(),
            probed: true,
        }
    }

    /// Takes in what a session reported. Returns whether anything changed.
    ///
    /// Lists replace the old ones only when the session reported them, so a
    /// session that has not reported yet cannot empty a catalog. Defaults come
    /// only from settled sessions whose values are still the agent's own.
    pub fn learn(&mut self, discovery: &Discovery) -> bool {
        let before = self.clone();
        if discovery.has_models() {
            self.models = discovery.models();
        }
        let modes = discovery.modes();
        if !modes.is_empty() {
            self.modes = modes;
        }
        let reasoning = discovery.reasoning();
        if discovery.settled && !discovery.chosen && (discovery.has_models() || reasoning.is_some())
        {
            self.default_model = discovery.current_model();
            self.reasoning = reasoning;
        }
        *self != before
    }

    /// Something worth showing is known: a model list or reasoning levels.
    pub fn knows_models(&self) -> bool {
        !self.models.is_empty() || self.reasoning.is_some()
    }

    pub fn plan_mode(&self) -> Option<String> {
        plan_mode(&self.modes)
    }

    /// Model options for the picker. An agent with reasoning levels and no
    /// model list gets one unnamed entry that carries them.
    pub fn options(&self) -> Vec<ModelOption> {
        let mut models = self.models.clone();
        if models.is_empty() && self.reasoning.is_some() {
            models.push(ModelOption {
                name: "Default model".to_owned(),
                ..Default::default()
            });
        }
        let active = self
            .default_model
            .clone()
            .or_else(|| models.first().map(|model| model.id.clone()));
        for model in &mut models {
            model.is_default = Some(model.id.as_str()) == active.as_deref();
            model.reasoning_discovery_pending = !model.is_default;
            if model.is_default
                && let Some(reasoning) = &self.reasoning
            {
                model.reasoning_efforts = reasoning.choices.clone();
                model.default_reasoning_effort = reasoning.current.clone();
            }
        }
        models
    }
}

/// The settings of every session on one agent process, kept current by the
/// process's event pump and by the replies to Meridian's own requests.
pub(super) struct LiveConfig {
    sessions: Mutex<HashMap<String, Discovery>>,
    /// Counts changes so waiters can tell that something new arrived.
    revision: watch::Sender<u64>,
    closed: AtomicBool,
    learn: Box<dyn Fn(&Discovery) + Send + Sync>,
}

impl LiveConfig {
    /// `learn` sees each session after every change to it.
    pub fn new(learn: impl Fn(&Discovery) + Send + Sync + 'static) -> Self {
        Self {
            sessions: Mutex::default(),
            revision: watch::Sender::new(0),
            closed: AtomicBool::new(false),
            learn: Box::new(learn),
        }
    }

    /// Runs `change` on the session; `change` returns whether it changed it.
    pub fn update(&self, session_id: &str, change: impl FnOnce(&mut Discovery) -> bool) {
        let mut sessions = self.sessions.lock().expect("ACP config mutex poisoned");
        let discovery = sessions.entry(session_id.to_owned()).or_default();
        if change(discovery) {
            (self.learn)(discovery);
            drop(sessions);
            self.revision.send_modify(|revision| *revision += 1);
        }
    }

    pub fn get(&self, session_id: &str) -> Discovery {
        self.read(session_id, Discovery::clone)
    }

    pub fn read<R>(&self, session_id: &str, read: impl FnOnce(&Discovery) -> R) -> R {
        let sessions = self.sessions.lock().expect("ACP config mutex poisoned");
        match sessions.get(session_id) {
            Some(discovery) => read(discovery),
            None => read(&Discovery::default()),
        }
    }

    /// The agent process is gone, so nothing more will arrive.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.revision.send_modify(|revision| *revision += 1);
    }

    /// Waits until `ready` holds for the session, the deadline passes, or
    /// the agent exits. Returns whether `ready` holds.
    pub async fn wait_until(
        &self,
        session_id: &str,
        deadline: Instant,
        ready: impl Fn(&Discovery) -> bool,
    ) -> bool {
        let mut changes = self.revision.subscribe();
        loop {
            if self.read(session_id, &ready) {
                return true;
            }
            if self.closed.load(Ordering::SeqCst)
                || tokio::time::timeout_at(deadline, changes.changed())
                    .await
                    .is_err()
            {
                return self.read(session_id, &ready);
            }
        }
    }

    /// Waits until no setting has changed for `quiet`, or until `deadline`.
    ///
    /// An agent may report its settings in several updates in a row, for
    /// example a model list and then the levels of the current model.
    /// Reading after the first one would take a partial state as the
    /// agent's defaults.
    pub async fn settle(&self, quiet: Duration, deadline: Instant) {
        let mut changes = self.revision.subscribe();
        while !self.closed.load(Ordering::SeqCst) {
            let until = (Instant::now() + quiet).min(deadline);
            if tokio::time::timeout_at(until, changes.changed())
                .await
                .is_err()
                || Instant::now() >= deadline
            {
                return;
            }
        }
    }
}

pub(super) fn option_values(options: &Value) -> impl Iterator<Item = &Value> {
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
                description: crate::description_of(item),
                ..ModelOption::default()
            })
        })
        .collect()
}

pub(super) fn str_at(value: &Value, pointer: &str) -> Option<String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model_option(current: &str) -> Value {
        json!({"id":"model","category":"model","type":"select","currentValue":current,
               "options":[{"value":"auto","name":"auto"},{"value":"opus","name":"Opus"}]})
    }

    fn effort_option(current: &str) -> Value {
        json!({"id":"effortLevel","category":"thought_level","type":"select","currentValue":current,
               "options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]})
    }

    fn config_update(options: Value) -> Value {
        json!({"sessionUpdate":"config_option_update","configOptions":options})
    }

    /// Like Kiro CLI 3.9.0, the reply has only a mode and the model list
    /// follows in an update. A second update then switches to a model with
    /// reasoning levels, as an agent restoring a saved choice would.
    fn late_reports(discovery: &mut Discovery) {
        let mode = json!({"id":"mode","category":"mode","type":"select","currentValue":"vibe",
                          "options":[{"value":"vibe","name":"Default"},{"value":"plan","name":"Plan"}]});
        discovery.apply_session(
            &json!({"sessionId":"s","modes":{"currentModeId":"vibe","availableModes":[{"id":"vibe","name":"Default"},{"id":"plan","name":"Plan"}]},
                    "configOptions":[mode.clone()]}),
            10,
        );
        discovery.apply_update(
            &config_update(json!([mode.clone(), model_option("auto")])),
            11,
        );
        discovery.apply_update(
            &config_update(json!([mode, model_option("opus"), effort_option("high")])),
            12,
        );
    }

    #[test]
    fn models_reported_after_the_session_reply_are_kept() {
        let mut discovery = Discovery::default();
        late_reports(&mut discovery);
        assert_eq!(
            discovery
                .models()
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            ["auto", "opus"]
        );
        assert_eq!(discovery.current_model().as_deref(), Some("opus"));
        assert_eq!(
            discovery.reasoning().unwrap().current.as_deref(),
            Some("high")
        );
        assert_eq!(discovery.plan_mode().as_deref(), Some("plan"));
    }

    #[test]
    fn an_older_report_handled_late_does_not_replace_a_newer_one() {
        let mut discovery = Discovery::default();
        discovery.apply_update(&config_update(json!([model_option("opus")])), 12);
        // The reply was sent first but reached its handler after the update.
        assert!(!discovery.apply_session(&json!({"configOptions":[model_option("auto")]}), 10));
        assert_eq!(discovery.current_model().as_deref(), Some("opus"));
        // Each source is ordered separately: a reply's older-API fields still apply.
        assert!(discovery.apply_session(
            &json!({"modes":{"currentModeId":"code","availableModes":[{"id":"code"}]}}),
            10
        ));
        assert_eq!(discovery.modes(), ["code"]);
    }

    fn reply(value: Value, sent_after: u64, seq: u64) -> Sequenced {
        Sequenced {
            value,
            seq,
            sent_after,
        }
    }

    #[test]
    fn a_model_switch_without_a_complete_list_drops_the_old_levels() {
        let mut discovery = Discovery::default();
        discovery.apply_update(
            &config_update(json!([model_option("auto"), effort_option("low")])),
            1,
        );
        discovery.apply_reply(
            Setting::Config("model"),
            &json!("opus"),
            &reply(json!({}), 1, 2),
        );
        assert_eq!(discovery.current_model().as_deref(), Some("opus"));
        assert!(discovery.reasoning().is_none());
        // The agent then reports the new model's levels.
        discovery.apply_update(
            &config_update(json!([model_option("opus"), effort_option("high")])),
            3,
        );
        assert_eq!(
            discovery.reasoning().unwrap().current.as_deref(),
            Some("high")
        );
    }

    fn legacy_session() -> Discovery {
        let mut discovery = Discovery::default();
        discovery.apply_session(
            &json!({"models":{"currentModelId":"a","availableModels":[{"modelId":"a"},{"modelId":"b"}]},
                    "configOptions":[effort_option("low")]}),
            1,
        );
        discovery
    }

    #[test]
    fn levels_reported_while_the_agent_switches_models_are_kept() {
        // Handled in order: the update lands before the reply.
        let mut discovery = legacy_session();
        discovery.apply_update(&config_update(json!([effort_option("high")])), 3);
        discovery.apply_reply(Setting::LegacyModel, &json!("b"), &reply(json!({}), 2, 4));
        assert_eq!(discovery.current_model().as_deref(), Some("b"));
        assert_eq!(
            discovery.reasoning().unwrap().current.as_deref(),
            Some("high")
        );

        // Handled late: the reply lands first and the update still counts.
        let mut discovery = legacy_session();
        discovery.apply_reply(Setting::LegacyModel, &json!("b"), &reply(json!({}), 2, 4));
        assert!(discovery.reasoning().is_none());
        assert!(discovery.apply_update(&config_update(json!([effort_option("high")])), 3));
        assert_eq!(
            discovery.reasoning().unwrap().current.as_deref(),
            Some("high")
        );

        // A report sent before the request describes the old model.
        let mut discovery = legacy_session();
        discovery.apply_reply(Setting::LegacyModel, &json!("b"), &reply(json!({}), 2, 4));
        assert!(!discovery.apply_update(&config_update(json!([effort_option("low")])), 2));
        assert!(discovery.reasoning().is_none());
    }

    #[test]
    fn config_options_take_precedence_over_the_older_fields() {
        let mut discovery = Discovery::default();
        discovery.apply_session(
            &json!({"models":{"currentModelId":"legacy","availableModels":[{"modelId":"legacy"}]},
                    "modes":{"currentModeId":"default","availableModes":[{"id":"default"}]},
                    "configOptions":[model_option("auto"),
                        {"id":"agent","category":"mode","type":"select","currentValue":"build",
                         "options":[{"value":"build","name":"Build"},{"value":"plan","name":"Plan"}]}]}),
            1,
        );
        assert_eq!(discovery.current_model().as_deref(), Some("auto"));
        assert!(matches!(
            discovery.model_setting(),
            Setting::Config("model")
        ));
        assert!(matches!(discovery.mode_setting(), Setting::Config("agent")));
        assert_eq!(discovery.current_mode().as_deref(), Some("build"));
    }

    #[test]
    fn uncategorized_and_grouped_options_are_understood() {
        let mut discovery = Discovery::default();
        discovery.apply_update(
            &config_update(json!([{"id":"model","type":"select","currentValue":"x",
                "options":[{"group":"g","name":"G","options":[{"value":"x","name":"X"},{"value":"y","name":"Y"}]}]}])),
            1,
        );
        assert!(discovery.offers_model("y"));
        assert_eq!(discovery.current_model().as_deref(), Some("x"));
    }

    #[test]
    fn the_catalog_learns_defaults_only_from_untouched_sessions() {
        let mut catalog = Catalog::default();
        let mut discovery = Discovery::default();
        discovery.apply_session(&json!({"configOptions":[]}), 1);
        assert!(!catalog.learn(&discovery), "nothing reported yet");
        discovery.apply_update(&config_update(json!([model_option("auto")])), 2);
        assert!(catalog.learn(&discovery), "the list is learned at once");
        assert_eq!(
            catalog.default_model, None,
            "a session still reporting has no defaults yet"
        );
        late_reports(&mut discovery);
        discovery.settled = true;
        assert!(catalog.learn(&discovery));
        assert_eq!(catalog.default_model.as_deref(), Some("opus"));

        let mut chosen = discovery.clone();
        chosen.chosen = true;
        chosen.apply_reply(
            Setting::Config("model"),
            &json!("auto"),
            &reply(json!({}), 12, 20),
        );
        assert!(!catalog.learn(&chosen));
        assert_eq!(catalog.default_model.as_deref(), Some("opus"));

        let options = catalog.options();
        assert!(options[1].is_default);
        assert_eq!(options[1].reasoning_efforts.len(), 2);
        assert!(options[0].reasoning_discovery_pending);
    }

    #[tokio::test]
    async fn waiters_see_settings_that_arrive_after_they_start() {
        let live = std::sync::Arc::new(LiveConfig::new(|_| {}));
        let deadline = Instant::now() + Duration::from_secs(5);
        let waiter = tokio::spawn({
            let live = live.clone();
            async move { live.wait_until("s", deadline, Discovery::has_models).await }
        });
        tokio::task::yield_now().await;
        live.update("s", |discovery| {
            discovery.apply_update(&config_update(json!([model_option("auto")])), 1)
        });
        assert!(waiter.await.unwrap());
    }

    #[tokio::test]
    async fn waiting_ends_when_the_agent_exits() {
        let live = std::sync::Arc::new(LiveConfig::new(|_| {}));
        let waiter = tokio::spawn({
            let live = live.clone();
            async move {
                live.wait_until(
                    "s",
                    Instant::now() + Duration::from_secs(60),
                    Discovery::has_models,
                )
                .await
            }
        });
        tokio::task::yield_now().await;
        live.close();
        assert!(
            !tokio::time::timeout(Duration::from_secs(5), waiter)
                .await
                .unwrap()
                .unwrap()
        );
    }

    #[test]
    fn a_models_description_is_carried_through() {
        let models = super::options(
            Some(&serde_json::json!([
                {"modelId": "a", "name": "A", "description": "Quick"},
                {"modelId": "b"},
            ])),
            "modelId",
            "name",
        );
        assert_eq!(models[0].description, "Quick");
        assert_eq!(models[1].description, "");
    }
}
