use super::CodexProvider;
use crate::ProviderError;
use crate::driver::ModelOption;
use serde_json::{Value, json};

const MAX_MODEL_PAGES: usize = 20;

impl CodexProvider {
    pub(super) async fn page_models(&self, _cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        if let Some(models) = self
            .models
            .lock()
            .expect("codex models mutex poisoned")
            .clone()
        {
            return Ok(models);
        }
        let server = self.server().await?;
        let mut models = Vec::new();
        let mut cursor = Value::Null;
        for _ in 0..MAX_MODEL_PAGES {
            let page = server
                .client
                .request("model/list", json!({ "cursor": cursor }))
                .await
                .map_err(|error| server.failure("model/list failed", error))?;
            for model in page
                .get("data")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if model.get("hidden").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let Some(id) = model
                    .get("id")
                    .or_else(|| model.get("model"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                let name = model
                    .get("displayName")
                    .and_then(Value::as_str)
                    .unwrap_or(id);
                let reasoning_efforts = model
                    .get("supportedReasoningEfforts")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|effort| {
                        let id = effort
                            .get("reasoningEffort")
                            .or_else(|| effort.get("id"))
                            .and_then(Value::as_str)?;
                        Some(crate::driver::ReasoningEffortOption {
                            name: None,
                            id: id.to_owned(),
                            description: crate::driver::description_of(effort),
                        })
                    })
                    .collect();
                models.push(ModelOption {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    description: crate::driver::description_of(model),
                    reasoning_efforts,
                    default_reasoning_effort: model
                        .get("defaultReasoningEffort")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    is_default: model.get("isDefault").and_then(Value::as_bool) == Some(true),
                    reasoning_discovery_pending: false,
                });
            }
            cursor = page.get("nextCursor").cloned().unwrap_or(Value::Null);
            if cursor.is_null() {
                break;
            }
        }
        *self.models.lock().expect("codex models mutex poisoned") = Some(models.clone());
        Ok(models)
    }
}
