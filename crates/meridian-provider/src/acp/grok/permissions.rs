use crate::request::auto_approves;
use meridian_core::domain::{ProviderRequestKind, RuntimeMode};
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

use super::Grok;

pub(crate) struct Asking<'a> {
    pub mode: &'a RuntimeMode,
    pub planning: bool,
    pub kind: &'a ProviderRequestKind,
    pub params: &'a Value,
    pub workspace: &'a Path,
}

pub(crate) fn grant_key(kind: &ProviderRequestKind, params: &Value) -> Option<String> {
    if *kind == ProviderRequestKind::FileChange {
        return None;
    }
    let input = &params["toolCall"]["rawInput"];
    if let Some(command) = input["command"].as_str() {
        return Some(format!("command:{command}"));
    }
    let title = params["toolCall"]["title"].as_str()?;
    Some(format!("tool:{title}:{input}"))
}

fn touched(params: &Value) -> Vec<&str> {
    let call = &params["toolCall"];
    let named = ["file_path", "path", "target_file"]
        .into_iter()
        .filter_map(|key| call["rawInput"][key].as_str());
    let located = call["locations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|location| location["path"].as_str());
    named.chain(located).collect()
}

async fn resolved(path: &Path) -> Option<PathBuf> {
    for ancestor in path.ancestors() {
        let Ok(real) = tokio::fs::canonicalize(ancestor).await else {
            continue;
        };
        let rest = path.strip_prefix(ancestor).ok()?;
        let mut parts = rest.components();
        let Some(first) = parts.next() else {
            return Some(real);
        };
        let dangling = tokio::fs::symlink_metadata(real.join(first))
            .await
            .is_ok_and(|entry| entry.is_symlink());
        if dangling || rest.components().any(|part| part == Component::ParentDir) {
            return None;
        }
        return Some(real.join(rest));
    }
    None
}

pub(crate) async fn inside(workspace: &Path, paths: &[&str]) -> bool {
    let Some(root) = resolved(workspace).await else {
        return false;
    };
    for path in paths {
        let target = resolved(&workspace.join(path)).await;
        if !target.is_some_and(|target| target.starts_with(&root)) {
            return false;
        }
    }
    !paths.is_empty()
}

impl Grok {
    pub(crate) async fn approves(&self, asking: Asking<'_>) -> bool {
        let Asking {
            mode,
            planning,
            kind,
            params,
            workspace,
        } = asking;
        let reads = *kind == ProviderRequestKind::FileRead;
        if planning && !reads {
            return false;
        }
        if grant_key(kind, params).is_some_and(|key| self.granted(&key)) {
            return true;
        }
        if !auto_approves(mode, kind) {
            return false;
        }
        *mode != RuntimeMode::AutoAcceptEdits
            || *kind != ProviderRequestKind::FileChange
            || inside(workspace, &touched(params)).await
    }
}
