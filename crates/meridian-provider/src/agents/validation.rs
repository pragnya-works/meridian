use super::{
    AgentDraft, MAX_ARG_LEN, MAX_ARGS, MAX_COMMAND_LEN, MAX_CUSTOM_AGENTS, MAX_ENV, MAX_ENV_KEY,
    MAX_ENV_VALUE, MAX_ID_LEN, MAX_MCP_BYTES, MAX_MCP_SERVERS, MAX_NAME_BYTES, MAX_NAME_CHARS,
};
use crate::catalog::ProvidersFile;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub fn slug_id(name: &str) -> String {
    let mut slug = String::new();
    let mut hyphen = false;
    for character in name.chars() {
        let lower = character.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            if slug.len() == MAX_ID_LEN {
                break;
            }
            slug.push(lower);
            hyphen = false;
        } else if !slug.is_empty() && !hyphen && slug.len() + 1 < MAX_ID_LEN {
            slug.push('-');
            hyphen = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

pub fn split_command_line(input: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut characters = input.chars().peekable();
    let mut single = false;
    let mut double = false;
    let mut token = false;
    while let Some(character) = characters.next() {
        match character {
            '\\' if !single => match characters.next() {
                Some(escaped) if escaped.is_control() => {
                    return Err(
                        "The command line contains an unsupported control character.".into(),
                    );
                }
                Some(escaped) => {
                    current.push(escaped);
                    token = true;
                }
                None => {
                    return Err("A trailing backslash has nothing to escape.".into());
                }
            },
            '\'' if !double => {
                single = !single;
                token = true;
            }
            '"' if !single => {
                double = !double;
                token = true;
            }
            character if character.is_whitespace() && !single && !double => {
                if token {
                    push_part(&mut parts, &mut current)?;
                    token = false;
                }
            }
            character if character.is_control() => {
                return Err("The command line contains an unsupported control character.".into());
            }
            character => {
                current.push(character);
                token = true;
            }
        }
    }
    if single || double {
        return Err("Close the open quote in the command line.".into());
    }
    if token {
        push_part(&mut parts, &mut current)?;
    }
    if parts.is_empty() {
        return Err("Enter a command.".into());
    }
    Ok(parts)
}

fn push_part(parts: &mut Vec<String>, current: &mut String) -> Result<(), String> {
    if parts.len() == MAX_ARGS + 1 {
        return Err(format!(
            "Use at most {MAX_ARGS} arguments after the program."
        ));
    }
    parts.push(std::mem::take(current));
    Ok(())
}

pub fn check_file(file: &ProvidersFile) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    if file.providers.len() > MAX_CUSTOM_AGENTS {
        return Err(format!(
            "providers.json has more than {MAX_CUSTOM_AGENTS} agents. Remove some before Meridian can manage them."
        ));
    }
    for provider in &file.providers {
        if provider.id.is_empty()
            || provider.id.len() > 256
            || provider.id.chars().any(char::is_control)
            || provider.command.chars().any(char::is_control)
        {
            return Err("providers.json contains an agent Meridian cannot read.".into());
        }
        if !seen.insert(provider.id.clone()) {
            return Err(format!(
                "providers.json lists “{}” more than once. Keep a single entry for that id.",
                provider.id
            ));
        }
    }
    Ok(())
}

pub fn prepare_draft(draft: &mut AgentDraft, launches: &BTreeSet<String>) -> Result<(), String> {
    draft.id = draft.id.trim().to_owned();
    draft.name = draft.name.trim().to_owned();
    draft.command = draft.command.trim().to_owned();
    draft.args.retain(|arg| !arg.is_empty());
    let mut env = BTreeMap::new();
    for (key, value) in std::mem::take(&mut draft.env) {
        let key = key.trim().to_owned();
        if key.is_empty() && value.is_empty() {
            continue;
        }
        if env.contains_key(&key) {
            return Err(env_duplicate(&key));
        }
        env.insert(key, value);
    }
    draft.env = env;
    validate_draft(draft, launches)
}

fn validate_draft(draft: &AgentDraft, launches: &BTreeSet<String>) -> Result<(), String> {
    if launches.contains(&draft.id) {
        return Err("This agent was added with --acp for this launch. Restart without that flag to manage it here.".into());
    }
    if draft.id == "replay" {
        return Err("“replay” is reserved.".into());
    }
    if !valid_id(&draft.id) {
        return Err("Agent ID must start with a lowercase letter and use lowercase letters, digits, or single hyphens (up to 64 characters).".into());
    }
    if draft.name.is_empty()
        || draft.name.chars().count() > MAX_NAME_CHARS
        || draft.name.len() > MAX_NAME_BYTES
        || draft.name.chars().any(char::is_control)
    {
        return Err(if draft.name.chars().any(char::is_control) {
            "The display name contains an unsupported character.".into()
        } else {
            "Enter a display name of up to 128 characters.".into()
        });
    }
    validate_command(&draft.command)?;
    validate_args(&draft.args)?;
    validate_env(&draft.env)?;
    validate_mcp(&draft.mcp_servers)
}

fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_ID_LEN
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && !id.ends_with('-')
        && !id.contains("--")
}

pub(super) fn validate_command(command: &str) -> Result<(), String> {
    if command.is_empty() || command.len() > MAX_COMMAND_LEN {
        return Err("Enter the program to launch.".into());
    }
    if command.chars().any(char::is_control) {
        return Err("The program path contains an unsupported character.".into());
    }
    if command == "." || command == ".." || command.ends_with('/') || command.ends_with('\\') {
        return Err("Enter a program, not a directory.".into());
    }
    Ok(())
}

pub(super) fn validate_args(args: &[String]) -> Result<(), String> {
    if args.len() > MAX_ARGS {
        return Err(format!("Use at most {MAX_ARGS} arguments."));
    }
    for arg in args {
        if arg.is_empty() || arg.len() > MAX_ARG_LEN || arg.chars().any(char::is_control) {
            return Err(if arg.chars().any(char::is_control) {
                "An argument contains an unsupported character.".into()
            } else if arg.is_empty() {
                "Remove blank arguments.".into()
            } else {
                format!("Each argument must be at most {MAX_ARG_LEN} characters.")
            });
        }
    }
    Ok(())
}

fn validate_env(env: &BTreeMap<String, String>) -> Result<(), String> {
    if env.len() > MAX_ENV {
        return Err(format!("Set at most {MAX_ENV} environment variables."));
    }
    for (key, value) in env {
        if !valid_env_key(key) {
            return Err(
                if key.chars().any(char::is_control) || key.len() > MAX_ENV_KEY {
                    "An environment name is invalid.".into()
                } else {
                    format!(
                        "“{key}” is not an environment name. Use letters, digits, and underscores, and don’t start with a digit."
                    )
                },
            );
        }
        if value.is_empty() {
            return Err(if key == "PATH" {
                "PATH cannot be empty.".into()
            } else {
                format!("{key} cannot be empty. Remove the variable instead.")
            });
        }
        if value.chars().any(char::is_control) {
            return Err(format!("{key} contains an unsupported character."));
        }
        if value.len() > MAX_ENV_VALUE {
            return Err(format!("The value of {key} is too long."));
        }
    }
    Ok(())
}

fn valid_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_alphabetic() || first == b'_' => {}
        _ => return false,
    }
    key.len() <= MAX_ENV_KEY && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn validate_mcp(servers: &[Value]) -> Result<(), String> {
    if servers.len() > MAX_MCP_SERVERS {
        return Err(format!("Configure at most {MAX_MCP_SERVERS} MCP servers."));
    }
    if servers.iter().any(|server| !server.is_object()) {
        return Err("Each MCP server must be a JSON object.".into());
    }
    let bytes = serde_json::to_vec(servers).map_err(|_| "Could not read the MCP server list.")?;
    if bytes.len() > MAX_MCP_BYTES {
        return Err("The MCP server list is too large.".into());
    }
    Ok(())
}

fn env_duplicate(key: &str) -> String {
    if valid_env_key(key) {
        format!("{key} is listed twice.")
    } else {
        "An environment variable is listed twice.".into()
    }
}
