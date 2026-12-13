use super::{Arc, Catalog, LaunchProfile, ModelOption, ProviderError};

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
