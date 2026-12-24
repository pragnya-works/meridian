use super::{AgentInventory, AgentOrigin, AgentProbe, AgentRecord, LaunchAgent};
use crate::catalog::{Catalog, CommandCheck, CustomProvider, PRESETS, Protocol, ProvidersFile};
use std::collections::BTreeSet;

pub fn inventory(
    catalog: &Catalog,
    file: &ProvidersFile,
    launches: &[LaunchAgent],
    warning: Option<String>,
) -> AgentInventory {
    let launch_ids = launches
        .iter()
        .map(|launch| launch.id.as_str())
        .collect::<BTreeSet<_>>();
    let mut yours = Vec::new();
    for provider in &file.providers {
        let preset = PRESETS.iter().find(|preset| preset.id == provider.id);
        let mut record =
            record_from_provider(catalog, provider, preset.map(|preset| preset.install_hint));
        if launch_ids.contains(provider.id.as_str()) {
            mark_launch(&mut record);
        }
        yours.push(record);
    }
    for launch in launches {
        if file
            .providers
            .iter()
            .any(|provider| provider.id == launch.id)
        {
            continue;
        }
        let mut record = record_from_launch(catalog, launch);
        mark_launch(&mut record);
        yours.push(record);
    }
    yours.sort_by(|left, right| {
        left.name
            .to_ascii_lowercase()
            .cmp(&right.name.to_ascii_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });

    let overridden = file
        .providers
        .iter()
        .map(|provider| provider.id.as_str())
        .collect::<BTreeSet<_>>();
    let mut builtins = Vec::new();
    for preset in PRESETS {
        if overridden.contains(preset.id) || launch_ids.contains(preset.id) {
            continue;
        }
        let enabled = !file.disabled.iter().any(|id| id == preset.id);
        let resolved = catalog.resolve_preset(preset);
        let installed = resolved.command.is_some();
        let (ready, status) = presence(enabled, installed);
        builtins.push(AgentRecord {
            id: preset.id.to_owned(),
            name: preset.name.to_owned(),
            origin: AgentOrigin::Preset,
            protocol: preset.protocol,
            enabled,
            ready,
            status,
            command: preset.program.to_owned(),
            args: preset.args.iter().map(|arg| (*arg).to_owned()).collect(),
            install_hint: preset.install_hint.to_owned(),
            resolved_path: resolved
                .command
                .and_then(|mut command| command.drain(..1).next()),
            editable: false,
            removable: false,
        });
    }
    yours.append(&mut builtins);
    AgentInventory {
        agents: yours,
        warning,
    }
}

fn record_from_provider(
    catalog: &Catalog,
    provider: &CustomProvider,
    install_hint: Option<&str>,
) -> AgentRecord {
    let path = catalog.which(&provider.command);
    let (ready, status) = presence(provider.enabled, path.is_some());
    AgentRecord {
        id: provider.id.clone(),
        name: provider.name.clone().unwrap_or_else(|| provider.id.clone()),
        origin: if install_hint.is_some() {
            AgentOrigin::Override
        } else {
            AgentOrigin::Custom
        },
        protocol: provider.protocol,
        enabled: provider.enabled,
        ready,
        status,
        command: provider.command.clone(),
        args: provider.args.clone(),
        install_hint: install_hint.unwrap_or("").to_owned(),
        resolved_path: path.map(|path| path.display().to_string()),
        editable: false,
        removable: false,
    }
}

fn record_from_launch(catalog: &Catalog, launch: &LaunchAgent) -> AgentRecord {
    let path = catalog.which(&launch.command);
    let (ready, status) = presence(true, path.is_some());
    AgentRecord {
        id: launch.id.clone(),
        name: launch.name.clone(),
        origin: AgentOrigin::Launch,
        protocol: Protocol::Acp,
        enabled: true,
        ready,
        status,
        command: launch.command.clone(),
        args: launch.args.clone(),
        install_hint: String::new(),
        resolved_path: path.map(|path| path.display().to_string()),
        editable: false,
        removable: false,
    }
}

fn mark_launch(record: &mut AgentRecord) {
    record.origin = AgentOrigin::Launch;
    record.editable = false;
    record.removable = false;
    record.enabled = true;
    record
        .status
        .push_str(" · --acp for this launch wins until restart");
}

fn presence(enabled: bool, installed: bool) -> (bool, String) {
    let status = if !installed {
        "Not installed".to_owned()
    } else if enabled {
        "Ready".to_owned()
    } else {
        "Installed".to_owned()
    };
    (enabled && installed, status)
}

pub(super) fn describe_check(check: CommandCheck, command: &str) -> AgentProbe {
    match check {
        CommandCheck::Found(path) => AgentProbe {
            message: format!(
                "Found {}. Meridian starts it when a thread uses this agent.",
                path.display()
            ),
            resolved_path: Some(path.display().to_string()),
        },
        CommandCheck::Missing => AgentProbe {
            resolved_path: None,
            message: format!("Command not found: {command}. Install it, or give the full path."),
        },
        CommandCheck::NotAFile => AgentProbe {
            resolved_path: None,
            message: format!("{command} is a directory, not a program."),
        },
        CommandCheck::NotExecutable => AgentProbe {
            resolved_path: None,
            message: format!("{command} exists, but it is not executable."),
        },
    }
}
