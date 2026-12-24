//! Bringing a session to what its thread asks for: model, mode and reasoning
//! level, and back to the agent's own values when the thread stops asking.

use super::config::{Discovery, LiveConfig, Setting};
use super::{AcpSession, FixedModel, LaunchProfile, SETTING_WAIT, SETTLE_LIMIT, SETTLE_QUIET};
use crate::{ProviderError, ProviderTurnRequest};
use meridian_acp::AcpClient;
use meridian_core::domain::{InteractionMode, RuntimeMode};
use serde_json::{Value, json};

impl LaunchProfile {
    pub(super) async fn apply_settings(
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
        let asking = asking_mode(&request.thread.runtime_mode, &discovery.modes());
        let wanted_mode = match request.thread.interaction_mode {
            InteractionMode::Plan => discovery.plan_mode(),
            InteractionMode::Default => asking.clone().or_else(|| settings.default_mode.clone()),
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
                // Whatever mode the session is in now may act without asking.
                Err(error) if asking.is_some() => {
                    return Err(session.failure("could not set the agent to ask first", error));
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

/// The mode in which the agent asks before it changes anything, for a thread
/// that does not give it that say; what the thread does allow is then answered
/// without the user. An agent's own default can be to decide by itself: Claude
/// Code's lets it write in the workspace unasked.
fn asking_mode(access: &RuntimeMode, offered: &[String]) -> Option<String> {
    let asks = matches!(
        access,
        RuntimeMode::ApprovalRequired | RuntimeMode::AutoAcceptEdits
    );
    offered
        .iter()
        .find(|mode| asks && *mode == "default")
        .cloned()
}

/// Waits for the agent's burst of setting reports to end. The session's
/// current values then count as the agent's defaults.
pub(super) async fn settle(live: &LiveConfig, session_id: &str) {
    live.settle(SETTLE_QUIET, tokio::time::Instant::now() + SETTLE_LIMIT)
        .await;
    live.update(session_id, |discovery| {
        !std::mem::replace(&mut discovery.settled, true)
    });
}

/// Switches the session's model the way the agent advertised it.
pub(super) async fn select_model(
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
