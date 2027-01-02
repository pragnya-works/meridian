use meridian_provider::ProviderDriver;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

pub fn driver(
    base_url: String,
    permissions: Option<Value>,
    home: &Path,
) -> Arc<dyn ProviderDriver> {
    let mut profile = json!({
        "model": "scripted/model",
        "enabled_providers": ["scripted"],
        "providers": {"scripted": {
            "package": "@opencode/ai/providers/openai-compatible",
            "name": "Scripted",
            "env": ["SCRIPTED_KEY"],
            "settings": {"baseURL": base_url, "encoding": "none"},
            "models": {"model": {
                "name": "Scripted", "modelID": "model", "tool_call": true,
                "limit": {"context": 100_000, "output": 4_000}
            }}
        }}
    });
    if let Some(permissions) = permissions {
        profile["permissions"] = permissions;
    }
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut env = vec![
        ("PATH".to_owned(), std::env::var("PATH").unwrap()),
        ("HOME".to_owned(), text(home)),
        ("SCRIPTED_KEY".to_owned(), "local".to_owned()),
        ("OPENCODE_CONFIG_CONTENT".to_owned(), profile.to_string()),
        ("OPENCODE_DISABLE_MODELS_FETCH".to_owned(), "1".to_owned()),
        ("OPENCODE_DISABLE_PROJECT_CONFIG".to_owned(), "1".to_owned()),
        ("NO_PROXY".to_owned(), "127.0.0.1".to_owned()),
        ("no_proxy".to_owned(), "127.0.0.1".to_owned()),
    ];
    for kind in ["CONFIG", "DATA", "CACHE", "STATE"] {
        let path = home.join(kind.to_lowercase());
        std::fs::create_dir_all(&path).unwrap();
        env.push((format!("XDG_{kind}_HOME"), text(&path)));
    }
    Arc::new(AcpProvider::new(AcpProviderConfig {
        instance_id: "opencode".into(),
        display_name: "OpenCode".into(),
        program: "opencode".into(),
        args: vec!["acp".into()],
        env,
        mcp_servers: json!([]),
    }))
}
