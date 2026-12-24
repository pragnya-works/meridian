use super::inventory::inventory;
use super::validation::{check_file, prepare_draft, slug_id, split_command_line};
use super::{AgentDraft, AgentOrigin, insert_agent, remove_agent, set_enabled};
use crate::catalog::{AgentSource, Catalog, ProvidersFile};
use serde_json::Value;
use std::collections::BTreeSet;

fn executable(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

fn catalog(dir: &std::path::Path) -> Catalog {
    Catalog::new(Some(dir.as_os_str().to_owned()), Some(dir))
}

fn sample(command: &str) -> AgentDraft {
    AgentDraft {
        id: "mine".into(),
        name: "Mine".into(),
        command: command.into(),
        ..AgentDraft::default()
    }
}

#[test]
fn slug_and_command_line_cover_quotes_and_rejects() {
    assert_eq!(slug_id("  My Agent!! "), "my-agent");
    assert_eq!(slug_id("---"), "");
    assert_eq!(
        split_command_line(r#"agent acp --name "My agent" --flag"#).unwrap(),
        ["agent", "acp", "--name", "My agent", "--flag"]
    );
    assert_eq!(split_command_line("'a b'").unwrap(), ["a b"]);
    assert!(split_command_line("agent \"unterminated").is_err());
    assert!(split_command_line("trailing \\").is_err());
    assert!(split_command_line("   ").is_err());
}

#[test]
fn drafts_reject_reserved_ids_secrets_in_errors_and_bad_shapes() {
    let mut draft = sample("agent");
    draft.id = "replay".into();
    let error = prepare_draft(&mut draft, &BTreeSet::new()).unwrap_err();
    assert!(error.contains("reserved"));

    let mut draft = sample("agent");
    draft.env.insert("TOKEN".into(), "super-secret".into());
    draft.env.insert("BAD KEY".into(), "nope".into());
    let error = prepare_draft(&mut draft, &BTreeSet::new()).unwrap_err();
    assert!(error.contains("BAD KEY"));
    assert!(!error.contains("super-secret"));
    assert!(!format!("{draft:?}").contains("super-secret"));

    let mut draft = sample("agent");
    draft.mcp_servers = vec![Value::String("nope".into())];
    assert!(prepare_draft(&mut draft, &BTreeSet::new()).is_err());

    let mut draft = sample("~/bin/");
    assert!(prepare_draft(&mut draft, &BTreeSet::new()).is_err());

    let mut launches = BTreeSet::new();
    launches.insert("mine".into());
    let mut draft = sample("agent");
    assert!(
        prepare_draft(&mut draft, &launches)
            .unwrap_err()
            .contains("--acp")
    );
}

#[test]
fn inventory_overrides_presets_and_preserves_disabled_builtins() {
    let dir = tempfile::tempdir().unwrap();
    let program = executable(dir.path(), "my-agent");
    let mut file = ProvidersFile::default();
    file.disabled.push("goose".into());
    file.disabled.push("kept-unknown".into());
    let mut saved = sample(&program.display().to_string());
    saved.id = "claude".into();
    saved.name = "Claude staging".into();
    insert_agent(&mut file, &saved).unwrap();
    let inventory = inventory(&catalog(dir.path()), &file, &[], None);
    assert_eq!(
        inventory
            .agents
            .iter()
            .filter(|agent| agent.id == "claude")
            .count(),
        1
    );
    let claude = inventory
        .agents
        .iter()
        .find(|agent| agent.id == "claude")
        .unwrap();
    assert_eq!(claude.origin, AgentOrigin::Override);
    assert!(claude.ready);
    let goose = inventory
        .agents
        .iter()
        .find(|agent| agent.id == "goose")
        .unwrap();
    assert!(!goose.enabled);
    assert_eq!(goose.status, "Not installed");
    set_enabled(&mut file, "goose", true).unwrap();
    assert!(!file.disabled.iter().any(|id| id == "goose"));
    assert!(file.disabled.iter().any(|id| id == "kept-unknown"));
    remove_agent(&mut file, "claude").unwrap();
    assert!(remove_agent(&mut file, "goose").is_err());
    let resolved = catalog(dir.path()).resolve_all(&file);
    assert_eq!(
        resolved
            .iter()
            .find(|agent| agent.id == "claude")
            .unwrap()
            .source,
        AgentSource::Preset
    );
}

#[test]
fn duplicate_ids_in_a_file_are_rejected() {
    let mut file = ProvidersFile::default();
    insert_agent(&mut file, &sample("agent")).unwrap();
    file.providers.push(file.providers[0].clone());
    assert!(check_file(&file).unwrap_err().contains("more than once"));
}
