use super::to_value;
use crate::Runtime;
use crate::transport::requests::{ProviderModelsInput, custom_model_params};
use crate::transport::wire::WireError;
use serde_json::Value;

pub(super) async fn dispatch_providers(
    runtime: &Runtime,
    method: &str,
    params: Value,
) -> Result<Value, WireError> {
    match method {
        "provider.list" => to_value(runtime.providers()),
        "provider.listAgents" => {
            to_value(runtime.list_agents().await.map_err(WireError::internal)?)
        }
        "provider.reloadAgents" => {
            to_value(runtime.reload_agents().await.map_err(WireError::internal)?)
        }
        "provider.saveAgent" => {
            let draft = serde_json::from_value(params).map_err(|_| WireError {
                code: -32602,
                message: "Invalid agent settings.".into(),
            })?;
            to_value(
                runtime
                    .save_agent(draft)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "provider.setAgentEnabled" => {
            let input: meridian_provider::agents::SetAgentEnabled = serde_json::from_value(params)
                .map_err(|_| WireError {
                    code: -32602,
                    message: "Invalid agent settings.".into(),
                })?;
            to_value(
                runtime
                    .set_agent_enabled(&input.id, input.enabled)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "provider.removeAgent" => {
            let input: meridian_provider::agents::RemoveAgent = serde_json::from_value(params)
                .map_err(|_| WireError {
                    code: -32602,
                    message: "Invalid agent settings.".into(),
                })?;
            to_value(
                runtime
                    .remove_agent(&input.id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "provider.probeAgent" => {
            let input: meridian_provider::agents::AgentProbeInput = serde_json::from_value(params)
                .map_err(|_| WireError {
                    code: -32602,
                    message: "Invalid agent settings.".into(),
                })?;
            to_value(runtime.probe_agent(&input).map_err(WireError::internal)?)
        }
        "provider.listCustomModels" => to_value(
            runtime
                .list_custom_models()
                .await
                .map_err(WireError::internal)?,
        ),
        "provider.addCustomModel" => to_value(
            runtime
                .add_custom_model(custom_model_params(params)?)
                .await
                .map_err(WireError::internal)?,
        ),
        "provider.updateCustomModel" => to_value(
            runtime
                .update_custom_model(custom_model_params(params)?)
                .await
                .map_err(WireError::internal)?,
        ),
        "provider.testCustomModel" => {
            runtime
                .test_custom_model(custom_model_params(params)?)
                .await
                .map_err(WireError::internal)?;
            Ok(Value::Bool(true))
        }
        "provider.models" => {
            let input: ProviderModelsInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let cwd = input
                .cwd
                .unwrap_or_else(|| std::env::temp_dir().display().to_string());
            let models = runtime
                .provider_models(&input.provider_instance_id, &cwd, input.model.as_deref())
                .await
                .map_err(WireError::internal)?;
            to_value(models)
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
