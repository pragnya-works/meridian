#[path = "grok_mock_agent/turns.rs"]
mod turns;

use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

const SESSION: &str = "grok-mock-session";

fn record(value: &Value) {
    let Some(path) = std::env::var_os("MOCK_GROK_LOG") else {
        return;
    };
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path);
    if let Ok(mut file) = file {
        writeln!(file, "{value}").ok();
    }
}

fn write(value: Value) {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &value).unwrap();
    stdout.write_all(b"\n").unwrap();
    stdout.flush().unwrap();
}

fn reply(id: &Value, result: Value) {
    write(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

fn config_options() -> Value {
    json!([{ "id": "model", "category": "model", "type": "select", "currentValue": "grok-big",
             "options": [{ "value": "grok-big", "name": "Grok Big" }] }])
}

fn initialize(id: &Value) {
    let grok = std::env::var_os("MOCK_NOT_GROK").is_none();
    reply(
        id,
        json!({
            "protocolVersion": 1,
            "agentCapabilities": {
                "loadSession": true,
                "sessionCapabilities": { "close": {} },
                "promptCapabilities": { "image": true },
            },
            "authMethods": [{ "id": "grok.com", "name": "grok.com" }],
            "_meta": { "grokShell": grok, "agentVersion": "1.0.122" },
        }),
    );
}

fn session_result() -> Value {
    json!({
        "sessionId": SESSION,
        "models": { "currentModelId": "grok-big", "availableModels": [
            { "modelId": "grok-big", "name": "Grok Big", "_meta": { "totalContextTokens": 500_000 } }
        ] },
        "configOptions": config_options(),
    })
}

pub fn main() {
    let silent = std::env::var("MOCK_SILENT").unwrap_or_default();
    let mut turns = turns::Turns::default();
    record(&json!({ "pid": std::process::id() }));
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        record(&value);
        let Some(method) = value.get("method").and_then(Value::as_str) else {
            turns.answered(&value);
            continue;
        };
        let id = value.get("id").cloned().unwrap_or(Value::Null);
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        if method == silent {
            continue;
        }
        match method {
            "initialize" => initialize(&id),
            "session/new" => reply(&id, session_result()),
            "session/load" => reply(&id, session_result()),
            "session/set_mode" => {
                turns.before_prompt();
                reply(&id, json!({}));
            }
            "session/set_config_option" => reply(&id, json!({ "configOptions": config_options() })),
            "session/prompt" => turns.prompt(id, &params),
            "session/cancel" => turns.cancel(),
            "session/close" => reply(&id, json!({})),
            "_x.ai/session/delete" => reply(&id, json!({ "success": true })),
            "_x.ai/subagent/cancel" => {
                reply(&id, json!({ "result": { "cancelled": true } }));
                turns.stop_child(params["subagentId"].as_str().unwrap_or_default());
            }
            "_x.ai/subagent/message" => {
                reply(
                    &id,
                    json!({ "result": { "kind": "accepted", "messageId": "m1" } }),
                );
                turns.message_child(&params);
            }
            _ if id.is_null() => {}
            _ => write(json!({ "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": "Method not found" } })),
        }
    }
    record(&json!({ "eof": true }));
}
