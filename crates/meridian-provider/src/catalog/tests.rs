use super::{AgentSource, Catalog, CustomProvider, PRESETS, Protocol, ProvidersFile};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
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

fn isolated(dir: &Path) -> Catalog {
    Catalog {
        search_path: dir.as_os_str().to_owned(),
        dirs: vec![dir.to_path_buf()],
        home: None,
    }
}

#[test]
fn home_install_dirs_are_searched_even_with_a_minimal_path() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".opencode/bin")).unwrap();
    let opencode = executable(&home.path().join(".opencode/bin"), "opencode");
    let catalog = Catalog::new(Some("/usr/bin".into()), Some(home.path()));
    assert_eq!(catalog.which("opencode"), Some(opencode));
}

#[test]
fn preset_prefers_native_binary_then_npx_fallback() {
    let dir = tempfile::tempdir().unwrap();
    executable(dir.path(), "claude");
    executable(dir.path(), "npx");
    let catalog = isolated(dir.path());
    let claude = PRESETS.iter().find(|preset| preset.id == "claude").unwrap();
    let resolved = catalog.resolve_preset(claude);
    let command = resolved.command.unwrap();
    assert!(command[0].ends_with("npx"));
    assert_eq!(
        command[1..],
        ["-y", "@agentclientprotocol/claude-agent-acp"]
    );

    executable(dir.path(), "claude-code-acp");
    let resolved = catalog.resolve_preset(claude);
    assert!(resolved.command.unwrap()[0].ends_with("claude-code-acp"));
}

#[test]
fn codex_uses_the_native_app_server() {
    let dir = tempfile::tempdir().unwrap();
    executable(dir.path(), "codex");
    let catalog = isolated(dir.path());
    let agents = catalog.resolve_all(&ProvidersFile::default());
    let codex = agents.iter().find(|agent| agent.id == "codex").unwrap();
    assert_eq!(codex.protocol, Protocol::CodexAppServer);
    assert_eq!(codex.command.as_ref().unwrap()[1..], ["app-server"]);
    let driver = catalog.driver(codex, &ProvidersFile::default()).unwrap();
    assert_eq!(driver.descriptor().driver, "codex");
}

#[test]
fn factory_droid_uses_the_installed_cli_in_acp_mode() {
    let dir = tempfile::tempdir().unwrap();
    let droid = executable(dir.path(), "droid");
    let catalog = isolated(dir.path());
    let file = ProvidersFile::default();
    let agents = catalog.resolve_all(&file);
    let factory = agents
        .iter()
        .find(|agent| agent.id == "factory-droid")
        .unwrap();
    assert_eq!(factory.protocol, Protocol::Acp);
    let config = catalog.acp_config(factory, &file).unwrap();
    assert_eq!(config.program, droid.to_string_lossy());
    assert_eq!(config.args, ["exec", "--output-format", "acp"]);
}

#[test]
fn npx_fallback_requires_the_underlying_cli() {
    let dir = tempfile::tempdir().unwrap();
    executable(dir.path(), "npx");
    let catalog = isolated(dir.path());
    let claude = PRESETS.iter().find(|preset| preset.id == "claude").unwrap();
    let resolved = catalog.resolve_preset(claude);
    assert!(resolved.command.is_none());
    assert!(resolved.status.contains("not installed"));
}

#[test]
fn config_overrides_presets_and_disables_by_id() {
    let dir = tempfile::tempdir().unwrap();
    executable(dir.path(), "devin");
    executable(dir.path(), "kiro-cli");
    let my_agent = executable(dir.path(), "my-agent");
    let file: ProvidersFile = serde_json::from_str(&format!(
        r#"{{
                "disabled": ["kiro"],
                "providers": [{{
                    "id": "devin", "name": "Devin (staging)",
                    "command": "{}", "args": ["acp", "--staging"],
                    "env": {{"DEVIN_ENV": "staging"}}
                }}]
            }}"#,
        my_agent.display()
    ))
    .unwrap();
    let catalog = isolated(dir.path());
    let agents = catalog.resolve_all(&file);
    assert!(!agents.iter().any(|agent| agent.id == "kiro"));
    let devin = agents
        .iter()
        .filter(|agent| agent.id == "devin")
        .collect::<Vec<_>>();
    assert_eq!(devin.len(), 1);
    assert_eq!(devin[0].source, AgentSource::Config);
    let config = catalog.acp_config(devin[0], &file).unwrap();
    assert_eq!(config.args, ["acp", "--staging"]);
    assert!(
        config
            .env
            .iter()
            .any(|(key, value)| key == "DEVIN_ENV" && value == "staging")
    );
    assert!(config.env.iter().any(|(key, _)| key == "PATH"));
    assert_eq!(config.display_name, "Devin (staging)");
}

#[test]
fn missing_config_file_is_empty_and_invalid_json_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        ProvidersFile::load(&dir.path().join("missing.json")).unwrap(),
        ProvidersFile::default()
    );
    let bad = dir.path().join("bad.json");
    std::fs::write(&bad, "{").unwrap();
    assert!(
        ProvidersFile::load(&bad)
            .unwrap_err()
            .contains("invalid provider config")
    );
}

#[test]
fn disabled_custom_agents_are_not_launchable() {
    let dir = tempfile::tempdir().unwrap();
    let program = executable(dir.path(), "my-agent");
    let file: ProvidersFile = serde_json::from_str(&format!(
        r#"{{"providers":[{{"id":"mine","command":"{}","enabled":false}}]}}"#,
        program.display()
    ))
    .unwrap();
    let agent = isolated(dir.path())
        .resolve_all(&file)
        .into_iter()
        .find(|agent| agent.id == "mine")
        .unwrap();
    assert!(agent.command.is_none());
    assert_eq!(agent.status, "turned off");
    assert!(isolated(dir.path()).driver(&agent, &file).is_none());
}

#[test]
fn tilde_paths_resolve_inside_the_home_directory() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("bin")).unwrap();
    let program = executable(&home.path().join("bin"), "my-agent");
    let catalog = Catalog::new(Some("/usr/bin".into()), Some(home.path()));
    assert_eq!(catalog.which("~/bin/my-agent"), Some(program));
    assert_eq!(
        catalog.diagnose("~/bin"),
        crate::catalog::CommandCheck::NotAFile
    );
}

#[test]
fn provider_debug_lists_environment_names_without_values() {
    let provider = CustomProvider {
        id: "mine".into(),
        name: None,
        command: "agent".into(),
        args: vec![],
        env: BTreeMap::from([("TOKEN".into(), "secret-value".into())]),
        mcp_servers: vec![],
        protocol: Protocol::Acp,
        enabled: true,
    };
    let rendered = format!("{provider:?}");
    assert!(rendered.contains("TOKEN"));
    assert!(!rendered.contains("secret-value"));
}
