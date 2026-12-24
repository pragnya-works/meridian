#![cfg(unix)]

#[path = "custom_models/endpoint.rs"]
mod endpoint;
#[path = "support/model_api.rs"]
mod model_api;
#[path = "custom_models/questions.rs"]
mod questions;
#[path = "custom_models/session.rs"]
mod session;
#[path = "custom_models/settings.rs"]
mod settings;

use meridian_core::domain::ModelSelection;
use meridian_core::ids::ProjectId;
use meridian_provider::ProviderRegistry;
use meridian_server::custom_models::ModelProtocol;
use meridian_server::{CreateProjectInput, Runtime};
use meridian_store::{Store, StoredEvent};
use serde_json::json;
use session::Session;
use settings::Settings;
use std::path::Path;
use std::time::Duration;

const MODEL: &str = "vendor/upstream-model";
const EDITED_MODEL: &str = "vendor/renamed-model";
const EDITED_NAME: &str = "Edited Coder";
const FILE_CONTENTS: &str = "Unique contents of the workspace file";
const WRITTEN: &str = "Text written after approval";
const REPLY: &str = "The workspace files were read and written.";

#[tokio::test]
#[ignore = "requires OpenCode 2.x; use cargo test -p meridian-server --test custom_models -- --ignored"]
async fn openai_compatible_runs_workspace_tool_through_opencode() {
    exercise(ModelProtocol::OpenAi).await;
}

#[tokio::test]
#[ignore = "requires OpenCode 2.x; use cargo test -p meridian-server --test custom_models -- --ignored"]
async fn anthropic_compatible_runs_workspace_tool_through_opencode() {
    exercise(ModelProtocol::Anthropic).await;
}

type Events = tokio::sync::broadcast::Receiver<Vec<StoredEvent>>;

async fn open(store: Store, data: &Path) -> Runtime {
    Runtime::with_workspace(store, ProviderRegistry::default(), data.into(), false)
        .await
        .unwrap()
}

async fn create_project(runtime: &Runtime, workspace: &Path, title: &str) -> ProjectId {
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: title.into(),
            workspace_root: workspace.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    project_id
}

async fn exercise(protocol: ModelProtocol) {
    tokio::time::timeout(Duration::from_secs(55), async {
        let session = Session::start(protocol).await;
        let runtime = session.add_and_restart().await;
        let model = session.assert_offered(&runtime).await;
        let selection = ModelSelection {
            provider_instance_id: session.custom.id.clone(),
            model: Some(model),
            options: [("effort".into(), json!(session.efforts.first))].into(),
        };
        let (thread_id, events) = session.start_turn(&runtime, selection.clone()).await;
        let mut settings = Settings::connect(runtime.clone()).await;
        session
            .edit_during_approval(&runtime, &mut settings, &thread_id, events)
            .await;
        session
            .follow_up_turns(&runtime, &mut settings, &thread_id, selection)
            .await;
        session.assert_saved_edit().await;
        settings.close().await;
        session.upstream.abort();
    })
    .await
    .expect("real custom coding-agent turn did not settle");
}
