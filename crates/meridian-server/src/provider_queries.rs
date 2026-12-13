use super::{Runtime, RuntimeError, RuntimeResult, agents, custom_models};
use meridian_provider::{ModelOption, ProviderDescriptor, usage::AccountUsage};
use std::{sync::Arc, time::Duration};
use tokio::sync::broadcast;

impl Runtime {
    pub async fn add_custom_model(
        &self,
        input: custom_models::CustomModelInput,
    ) -> RuntimeResult<String> {
        self.custom_models()?
            .add(input)
            .await
            .map_err(RuntimeError::CustomModel)
    }

    pub async fn test_custom_model(
        &self,
        input: custom_models::CustomModelEdit,
    ) -> RuntimeResult<()> {
        self.custom_models()?
            .test_connection(input)
            .await
            .map_err(RuntimeError::CustomModel)
    }

    pub async fn list_custom_models(&self) -> RuntimeResult<Vec<custom_models::SavedCustomModel>> {
        Ok(self.custom_models()?.list().await)
    }

    pub async fn update_custom_model(
        &self,
        input: custom_models::CustomModelEdit,
    ) -> RuntimeResult<String> {
        self.custom_models()?
            .update(input)
            .await
            .map_err(RuntimeError::CustomModel)
    }

    fn custom_models(&self) -> RuntimeResult<&custom_models::CustomModels> {
        self.custom_models.as_deref().ok_or_else(|| {
            RuntimeError::CustomModel("Custom models are unavailable on this server.".into())
        })
    }

    pub async fn protect_launch_agents(
        &self,
        launches: Vec<meridian_provider::agents::LaunchAgent>,
    ) {
        if let Some(agents) = &self.agents {
            agents.protect(launches).await;
        }
    }

    pub async fn list_agents(&self) -> RuntimeResult<meridian_provider::agents::AgentInventory> {
        Ok(self.agents()?.list().await)
    }

    pub async fn reload_agents(&self) -> RuntimeResult<meridian_provider::agents::AgentInventory> {
        self.agents()?.reload().await.map_err(RuntimeError::Agent)
    }

    pub async fn save_agent(
        &self,
        draft: meridian_provider::agents::AgentDraft,
    ) -> RuntimeResult<meridian_provider::agents::AgentInventory> {
        self.agents()?
            .save(draft)
            .await
            .map_err(RuntimeError::Agent)
    }

    pub async fn set_agent_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> RuntimeResult<meridian_provider::agents::AgentInventory> {
        self.agents()?
            .set_enabled(id, enabled)
            .await
            .map_err(RuntimeError::Agent)
    }

    pub async fn remove_agent(
        &self,
        id: &str,
    ) -> RuntimeResult<meridian_provider::agents::AgentInventory> {
        self.agents()?.remove(id).await.map_err(RuntimeError::Agent)
    }

    pub fn probe_agent(
        &self,
        input: &meridian_provider::agents::AgentProbeInput,
    ) -> RuntimeResult<meridian_provider::agents::AgentProbe> {
        self.agents()?.probe(input).map_err(RuntimeError::Agent)
    }

    fn agents(&self) -> RuntimeResult<&agents::Agents> {
        self.agents.as_deref().ok_or_else(|| {
            RuntimeError::Agent("Agent management is unavailable on this server.".into())
        })
    }

    pub fn providers(&self) -> Vec<ProviderDescriptor> {
        self.providers.descriptors()
    }

    pub async fn provider_usage(&self, instance_id: &str) -> AccountUsage {
        let Ok(driver) = self.providers.get(instance_id) else {
            return AccountUsage::Unavailable;
        };
        let Ok(_permit) = self.usage_slots.try_acquire() else {
            return AccountUsage::Busy;
        };
        let reading = tokio::time::timeout(Duration::from_secs(12), driver.account_usage()).await;
        match self.providers.get(instance_id) {
            Ok(current) if Arc::ptr_eq(&driver, &current) => {
                reading.unwrap_or(AccountUsage::Unavailable)
            }
            _ => AccountUsage::Unavailable,
        }
    }

    pub async fn provider_models(
        &self,
        instance_id: &str,
        cwd: &str,
        model: Option<&str>,
    ) -> RuntimeResult<Vec<ModelOption>> {
        let provider = self.providers.get(instance_id)?;
        Ok(match model {
            Some(model) => provider.models_for_selection(cwd, model).await?,
            None => provider.list_models(cwd).await?,
        })
    }

    /// Instance ids of providers whose descriptor or model catalog changed.
    pub fn subscribe_provider_changes(&self) -> broadcast::Receiver<String> {
        self.providers.subscribe_changes()
    }
}
