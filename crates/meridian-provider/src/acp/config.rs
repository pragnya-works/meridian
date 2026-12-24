#[cfg(test)]
mod tests;

use crate::driver::{ModelOption, ReasoningEffortOption};
use meridian_acp::Sequenced;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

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

#[derive(Clone, Copy, Debug)]
pub(super) enum Setting<'a> {
    Config(&'a str),
    LegacyModel,
    LegacyMode,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Discovery {
    config: Vec<Value>,
    config_seq: u64,
    legacy_models: Vec<ModelOption>,
    legacy_current_model: Option<String>,
    models_seq: u64,
    legacy_modes: Vec<String>,
    legacy_current_mode: Option<String>,
    modes_seq: u64,
    pub chosen: bool,
    pub settled: bool,
}

impl Discovery {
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

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Catalog {
    pub models: Vec<ModelOption>,
    pub default_model: Option<String>,
    pub modes: Vec<String>,
    pub reasoning: Option<ReasoningControl>,
    pub probed: bool,
}

impl Catalog {
    pub fn of(discovery: &Discovery) -> Self {
        Self {
            models: discovery.models(),
            default_model: discovery.current_model(),
            modes: discovery.modes(),
            reasoning: discovery.reasoning(),
            probed: true,
        }
    }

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

    pub fn knows_models(&self) -> bool {
        !self.models.is_empty() || self.reasoning.is_some()
    }

    pub fn plan_mode(&self) -> Option<String> {
        plan_mode(&self.modes)
    }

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

pub(super) struct LiveConfig {
    sessions: Mutex<HashMap<String, Discovery>>,
    revision: watch::Sender<u64>,
    closed: AtomicBool,
    learn: Box<dyn Fn(&Discovery) + Send + Sync>,
}

impl LiveConfig {
    pub fn new(learn: impl Fn(&Discovery) + Send + Sync + 'static) -> Self {
        Self {
            sessions: Mutex::default(),
            revision: watch::Sender::new(0),
            closed: AtomicBool::new(false),
            learn: Box::new(learn),
        }
    }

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

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.revision.send_modify(|revision| *revision += 1);
    }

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
                description: crate::driver::description_of(item),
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
