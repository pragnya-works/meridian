use super::Agents;
use meridian_provider::ProviderRegistry;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::agents::{AgentDraft, AgentOrigin, LaunchAgent};
use meridian_provider::catalog::Catalog;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn expect_err<T, E: std::fmt::Display>(result: Result<T, E>) -> E {
    match result {
        Err(error) => error,
        Ok(_) => panic!("expected an error"),
    }
}

fn executable(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

async fn open(dir: &Path, registry: ProviderRegistry) -> Agents {
    Agents::open_with(
        dir.join("providers.json"),
        registry,
        Catalog::new(Some(dir.as_os_str().to_owned()), Some(dir)),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn save_registers_updates_keep_the_process_and_removal_restores_a_preset() {
    let dir = tempfile::tempdir().unwrap();
    executable(dir.path(), "goose");
    let program = executable(dir.path(), "my-agent");
    let registry = ProviderRegistry::default();
    let agents = open(dir.path(), registry.clone()).await;

    let saved = agents
        .save(AgentDraft {
            id: "mine".into(),
            name: "Mine".into(),
            command: program.display().to_string(),
            args: vec!["acp".into()],
            env: BTreeMap::from([("TOKEN".into(), "secret-value".into())]),
            mcp_servers: vec![serde_json::json!({"token": "mcp-token"})],
            ..AgentDraft::default()
        })
        .await
        .unwrap();
    let saved_body = serde_json::to_string(&saved).unwrap();
    assert!(!saved_body.contains("secret-value"));
    assert!(!saved_body.contains("mcp-token"));
    assert!(
        saved
            .agents
            .iter()
            .any(|agent| agent.id == "mine" && agent.ready)
    );
    assert!(saved.warning.is_none());
    let first = registry.get("mine").unwrap();
    assert_eq!(first.descriptor().display_name, "Mine");

    let again = agents
        .save(AgentDraft {
            id: "mine".into(),
            name: "Mine".into(),
            command: program.display().to_string(),
            args: vec!["acp".into()],
            env: BTreeMap::from([("TOKEN".into(), "secret-value".into())]),
            mcp_servers: vec![serde_json::json!({"token": "mcp-token"})],
            ..AgentDraft::default()
        })
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&first, &registry.get("mine").unwrap()));
    let again_body = serde_json::to_string(&again).unwrap();
    assert!(!again_body.contains("secret-value"));
    assert!(!again_body.contains("mcp-token"));
    assert!(!format!("{again:?}").contains("secret-value"));
    assert!(!format!("{again:?}").contains("mcp-token"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = tokio::fs::metadata(dir.path().join("providers.json"))
            .await
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        tokio::fs::set_permissions(
            dir.path().join("providers.json"),
            std::fs::Permissions::from_mode(0o644),
        )
        .await
        .unwrap();
        let exposed = agents.list().await;
        let exposed_body = serde_json::to_string(&exposed).unwrap();
        assert!(!exposed_body.contains("secret-value"));
        assert!(!exposed_body.contains("mcp-token"));
        let warning = exposed.warning.unwrap();
        assert!(warning.contains("other accounts"));
        assert!(!warning.contains("secret-value"));
        assert!(!warning.contains("mcp-token"));
    }
    let stored = tokio::fs::read_to_string(dir.path().join("providers.json"))
        .await
        .unwrap();
    assert!(stored.contains("secret-value"));
    assert!(stored.contains("mcp-token"));

    agents
        .save(AgentDraft {
            id: "mine".into(),
            name: "Mine renamed".into(),
            command: program.display().to_string(),
            args: vec!["acp".into(), "--verbose".into()],
            ..AgentDraft::default()
        })
        .await
        .unwrap();
    assert!(!Arc::ptr_eq(&first, &registry.get("mine").unwrap()));
    assert_eq!(
        registry.get("mine").unwrap().descriptor().display_name,
        "Mine renamed"
    );

    agents.set_enabled("mine", false).await.unwrap();
    assert!(registry.get("mine").is_err());
    agents.set_enabled("goose", false).await.unwrap();
    agents.reload().await.unwrap();
    assert!(registry.get("goose").is_err());
    agents.set_enabled("goose", true).await.unwrap();
    assert_eq!(
        registry.get("goose").unwrap().descriptor().display_name,
        "Goose"
    );

    agents.remove("mine").await.unwrap();
    assert!(registry.get("mine").is_err());
    let file = tokio::fs::read_to_string(dir.path().join("providers.json"))
        .await
        .unwrap();
    assert!(!file.contains("secret-value"));
    assert!(!file.contains("mcp-token"));
}

#[tokio::test]
async fn reload_waits_for_an_in_flight_save() {
    let dir = tempfile::tempdir().unwrap();
    executable(dir.path(), "goose");
    let registry = ProviderRegistry::default();
    let agents = Arc::new(open(dir.path(), registry.clone()).await);
    let writer = Arc::clone(&agents);
    let reader = Arc::clone(&agents);
    let written = tokio::spawn(async move {
        for enabled in [true, false, true, false, true, false] {
            writer.set_enabled("goose", enabled).await.unwrap();
        }
    });
    let read = tokio::spawn(async move {
        for _ in 0..6 {
            reader.reload().await.unwrap();
        }
    });
    written.await.unwrap();
    read.await.unwrap();
    let file = tokio::fs::read_to_string(dir.path().join("providers.json"))
        .await
        .unwrap();
    let disabled = file.contains("\"goose\"");
    let view = agents.list().await;
    let enabled = view
        .agents
        .iter()
        .find(|agent| agent.id == "goose")
        .unwrap()
        .enabled;
    assert_eq!(enabled, !disabled);
    assert_eq!(registry.get("goose").is_ok(), enabled);
}

#[tokio::test]
async fn a_launch_flag_is_not_replaced_or_removed() {
    let dir = tempfile::tempdir().unwrap();
    let program = executable(dir.path(), "my-agent");
    let registry = ProviderRegistry::default();
    registry
        .clone()
        .register(Arc::new(AcpProvider::new(AcpProviderConfig {
            instance_id: "mine".into(),
            display_name: "From flag".into(),
            program: program.display().to_string(),
            args: vec!["from-flag".into()],
            env: vec![],
            mcp_servers: Value::Array(vec![]),
        })));
    let agents = open(dir.path(), registry.clone()).await;
    agents
        .protect(vec![LaunchAgent {
            id: "mine".into(),
            name: "From flag".into(),
            command: program.display().to_string(),
            args: vec!["from-flag".into()],
        }])
        .await;
    let error = agents
        .save(AgentDraft {
            id: "mine".into(),
            name: "From file".into(),
            command: program.display().to_string(),
            args: vec!["from-file".into()],
            ..AgentDraft::default()
        })
        .await
        .unwrap_err();
    assert!(error.contains("--acp"));
    assert!(!error.contains("from-file"));
    registry
        .clone()
        .register(Arc::new(AcpProvider::new(AcpProviderConfig {
            instance_id: "mine".into(),
            display_name: "From flag".into(),
            program: program.display().to_string(),
            args: vec!["from-flag".into()],
            env: vec![],
            mcp_servers: Value::Array(vec![]),
        })));
    let pinned = registry.get("mine").unwrap();
    agents.reload().await.unwrap();
    assert!(Arc::ptr_eq(&pinned, &registry.get("mine").unwrap()));
    let error = agents.set_enabled("mine", false).await.unwrap_err();
    assert!(error.contains("--acp"));
    assert!(!error.contains("from-file"));
    let listed = agents.list().await;
    let mine = listed
        .agents
        .iter()
        .find(|agent| agent.id == "mine")
        .unwrap();
    assert_eq!(mine.origin, AgentOrigin::Launch);
    assert!(!mine.editable);
}

#[tokio::test]
async fn corrupt_and_duplicate_files_are_refused_without_being_rewritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    tokio::fs::write(&path, "{").await.unwrap();
    let error = expect_err(Agents::open(path.clone(), ProviderRegistry::default()).await);
    assert!(error.contains("invalid provider config"));
    assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), "{");

    tokio::fs::write(
        &path,
        r#"{"providers":[{"id":"mine","command":"agent"},{"id":"mine","command":"other"}]}"#,
    )
    .await
    .unwrap();
    let error = expect_err(Agents::open(path.clone(), ProviderRegistry::default()).await);
    assert!(error.contains("more than once"));
    assert!(
        tokio::fs::read_to_string(&path)
            .await
            .unwrap()
            .contains("other")
    );
}

#[tokio::test]
async fn another_providers_id_cannot_be_taken() {
    let dir = tempfile::tempdir().unwrap();
    let registry = ProviderRegistry::default();
    registry
        .clone()
        .register(Arc::new(AcpProvider::new(AcpProviderConfig {
            instance_id: "custom-model".into(),
            display_name: "Custom model".into(),
            program: "opencode".into(),
            args: vec![],
            env: vec![],
            mcp_servers: Value::Array(vec![]),
        })));
    let agents = open(dir.path(), registry).await;
    let error = agents
        .save(AgentDraft {
            id: "custom-model".into(),
            name: "Taken".into(),
            command: "agent".into(),
            ..AgentDraft::default()
        })
        .await
        .unwrap_err();
    assert!(error.contains("already used"));
    assert!(!dir.path().join("providers.json").exists());
}

#[tokio::test]
async fn enabling_a_missing_agent_does_not_write_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let agents = open(dir.path(), ProviderRegistry::default()).await;
    let error = agents.set_enabled("claude", true).await.unwrap_err();
    assert!(error.contains("not installed"));
    assert!(!error.contains("claude-agent-acp"));
    assert!(!error.contains("npx"));
    assert!(!dir.path().join("providers.json").exists());
}
