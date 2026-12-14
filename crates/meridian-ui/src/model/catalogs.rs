use super::AppModel;
use crate::client::ClientCommand;
use meridian_provider::ModelOption;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelCatalog {
    Loading,
    Ready(Vec<ModelOption>),
    Failed(String),
}

pub(super) struct CatalogEntry {
    pub(super) catalog: ModelCatalog,
    /// Successful catalogs are shared. A failed probe belongs to its working directory.
    cwd: Option<String>,
    pub(super) stale: bool,
}

impl CatalogEntry {
    pub(super) fn loading(cwd: Option<String>) -> Self {
        Self {
            catalog: ModelCatalog::Loading,
            cwd,
            stale: false,
        }
    }
}

impl AppModel {
    pub fn models(&self, provider_instance_id: &str) -> Option<&ModelCatalog> {
        Some(&self.models.get(provider_instance_id)?.get(&None)?.catalog)
    }

    pub fn selected_model_options(&self, provider: &str, model: &str) -> Option<&ModelCatalog> {
        Some(
            &self
                .models
                .get(provider)?
                .get(&Some(model.to_owned()))?
                .catalog,
        )
    }

    pub fn ensure_models(
        &mut self,
        provider_instance_id: &str,
        cwd: Option<String>,
    ) -> Option<ClientCommand> {
        self.ensure_model_catalog(provider_instance_id, None, cwd)
    }

    pub fn ensure_model_catalog(
        &mut self,
        provider_instance_id: &str,
        model: Option<String>,
        cwd: Option<String>,
    ) -> Option<ClientCommand> {
        let catalogs = self
            .models
            .entry(provider_instance_id.to_owned())
            .or_default();
        if let Some(entry) = catalogs.get_mut(&model) {
            let failed = matches!(entry.catalog, ModelCatalog::Failed(_));
            if !(entry.stale || (failed && entry.cwd != cwd)) {
                return None;
            }
            if failed {
                entry.catalog = ModelCatalog::Loading;
            }
            entry.stale = false;
            entry.cwd.clone_from(&cwd);
        } else {
            catalogs.insert(model.clone(), CatalogEntry::loading(cwd.clone()));
        }
        Some(ClientCommand::LoadModels {
            provider_instance_id: provider_instance_id.to_owned(),
            model,
            cwd,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ClientUpdate;

    #[test]
    fn an_edited_custom_model_reloads_the_catalog_without_hiding_it() {
        let mut model = AppModel::default();
        model.ensure_models("team-coder", None);
        let ready = ModelCatalog::Ready(vec![ModelOption {
            id: "gateway/model".to_owned(),
            ..Default::default()
        }]);
        model.apply(ClientUpdate::Models {
            model: None,
            provider_instance_id: "team-coder".to_owned(),
            result: Ok(vec![ModelOption {
                id: "gateway/model".to_owned(),
                ..Default::default()
            }]),
        });
        model.apply(ClientUpdate::CustomModelUpdated(Ok("team-coder".into())));
        assert_eq!(model.models("team-coder"), Some(&ready));
        assert!(model.ensure_models("team-coder", None).is_some());
        assert_eq!(model.models("team-coder"), Some(&ready));
        assert!(model.ensure_models("team-coder", None).is_none());
    }

    #[test]
    fn a_provider_change_reloads_its_list_without_hiding_it() {
        let mut model = AppModel::default();
        // Before discovery finished, the agent reported no models.
        model.ensure_models("kiro", None);
        model.apply(ClientUpdate::Models {
            model: None,
            provider_instance_id: "kiro".to_owned(),
            result: Ok(vec![]),
        });
        model.apply(ClientUpdate::ProviderChanged("kiro".into()));
        assert_eq!(model.models("kiro"), Some(&ModelCatalog::Ready(vec![])));
        assert!(model.ensure_models("kiro", None).is_some());
        assert!(model.ensure_models("kiro", None).is_none());
        // A provider whose list was never shown is left alone.
        model.apply(ClientUpdate::ProviderChanged("codex".into()));
        assert_eq!(model.models("codex"), None);
    }

    #[test]
    fn a_late_failure_only_blocks_its_own_folder() {
        for selection in [None, Some("smart".to_owned())] {
            let mut model = AppModel::default();
            let ensure = |model: &mut AppModel, path: &str| {
                model.ensure_model_catalog("agent", selection.clone(), Some(path.into()))
            };
            assert!(ensure(&mut model, "/gone").is_some());
            // Switching while discovery is pending shares that one request.
            assert!(ensure(&mut model, "/valid").is_none());
            model.apply(ClientUpdate::Models {
                provider_instance_id: "agent".into(),
                model: selection.clone(),
                result: Err("missing folder".into()),
            });
            assert!(ensure(&mut model, "/gone").is_none());
            assert!(matches!(ensure(&mut model, "/valid"),
                Some(ClientCommand::LoadModels { cwd: Some(path), model, .. })
                    if path == "/valid" && model == selection));
            assert!(ensure(&mut model, "/valid").is_none());
            model.apply(ClientUpdate::Models {
                provider_instance_id: "agent".into(),
                model: selection.clone(),
                result: Ok(vec![]),
            });
            assert!(ensure(&mut model, "/other").is_none());
        }
    }

    #[test]
    fn models_are_requested_once_per_provider() {
        let mut model = AppModel::default();
        assert!(model.ensure_models("codex", None).is_some());
        assert!(model.ensure_models("codex", None).is_none());
        assert_eq!(model.models("codex"), Some(&ModelCatalog::Loading));
        model.apply(ClientUpdate::Models {
            model: None,
            provider_instance_id: "codex".to_owned(),
            result: Err("not installed".to_owned()),
        });
        assert_eq!(
            model.models("codex"),
            Some(&ModelCatalog::Failed("not installed".to_owned()))
        );
    }
}
