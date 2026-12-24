use super::to_value;
use crate::Runtime;
use crate::transport::dispatch::{answer, reply};
use crate::transport::requests::{ProviderModelsInput, decode, decode_agent, decode_custom_model};
use crate::transport::wire::WireError;
use meridian_provider::agents::{AgentProbeInput, RemoveAgent, SetAgentEnabled};
use serde_json::Value;

pub(super) async fn dispatch_providers(
    runtime: &Runtime,
    method: &str,
    params: Value,
) -> Result<Value, WireError> {
    match method {
        "provider.list" => to_value(runtime.providers()),
        "provider.listAgents" => answer(runtime.list_agents()).await,
        "provider.reloadAgents" => answer(runtime.reload_agents()).await,
        "provider.saveAgent" => {
            reply(decode_agent(params), |draft| runtime.save_agent(draft)).await
        }
        "provider.setAgentEnabled" => {
            reply(decode_agent(params), |input: SetAgentEnabled| async move {
                runtime.set_agent_enabled(&input.id, input.enabled).await
            })
            .await
        }
        "provider.removeAgent" => {
            reply(decode_agent(params), |input: RemoveAgent| async move {
                runtime.remove_agent(&input.id).await
            })
            .await
        }
        "provider.probeAgent" => {
            let input: AgentProbeInput = decode_agent(params)?;
            to_value(runtime.probe_agent(&input).map_err(WireError::internal)?)
        }
        "provider.listCustomModels" => answer(runtime.list_custom_models()).await,
        "provider.addCustomModel" => {
            reply(decode_custom_model(params), |input| {
                runtime.add_custom_model(input)
            })
            .await
        }
        "provider.updateCustomModel" => {
            reply(decode_custom_model(params), |input| {
                runtime.update_custom_model(input)
            })
            .await
        }
        "provider.testCustomModel" => {
            reply(decode_custom_model(params), |input| async move {
                runtime.test_custom_model(input).await.map(|_| true)
            })
            .await
        }
        "provider.models" => {
            let input: ProviderModelsInput = decode(params)?;
            let cwd = input
                .cwd
                .unwrap_or_else(|| std::env::temp_dir().display().to_string());
            answer(runtime.provider_models(
                &input.provider_instance_id,
                &cwd,
                input.model.as_deref(),
            ))
            .await
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
