use serde_json::{Map, Value, json};

pub(super) fn overrides(servers: &[Value]) -> Value {
    let mut overrides = Map::new();
    for server in servers {
        let Some(name) = server["name"].as_str() else {
            continue;
        };
        let pairs = server["env"].as_array().into_iter().flatten();
        let env: Map<String, Value> = pairs
            .filter_map(|pair| Some((pair["name"].as_str()?.to_owned(), pair["value"].clone())))
            .collect();
        overrides.insert(
            format!("mcp_servers.{name}"),
            json!({ "command": server["command"], "args": server["args"], "env": env }),
        );
    }
    Value::Object(overrides)
}
