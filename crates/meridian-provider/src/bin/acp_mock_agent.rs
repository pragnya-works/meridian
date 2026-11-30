use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

fn write(value: Value) {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &value).unwrap();
    stdout.write_all(b"\n").unwrap();
    stdout.flush().unwrap();
}

fn main() {
    let stdin = io::stdin();
    let mut pending_prompt = String::new();
    let mut awaiting_permission = false;
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if value.get("method").is_none() {
            if awaiting_permission && value.get("id") == Some(&json!(900)) {
                awaiting_permission = false;
                emit_completion(&pending_prompt);
            }
            continue;
        }
        let method = value["method"].as_str().unwrap_or_default();
        let id = value.get("id").cloned();
        match method {
            "initialize" => write(json!({
                "jsonrpc":"2.0","id":id.unwrap(),"result":{
                    "protocolVersion":2,
                    "info":{"name":"meridian-acp-mock","version":"0.1.0"},
                    "capabilities":{"sessions":{}}
                }
            })),
            "session/new" => write(json!({
                "jsonrpc":"2.0","id":id.unwrap(),"result":{"sessionId":"mock-session"}
            })),
            "session/prompt" => {
                pending_prompt = value["params"]["prompt"][0]["text"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned();
                write(json!({"jsonrpc":"2.0","id":id.unwrap(),"result":{"accepted":true}}));
                write(json!({"jsonrpc":"2.0","method":"session/update","params":{
                    "sessionId":"mock-session",
                    "update":{"sessionUpdate":"state_update","state":"running"}
                }}));
                if pending_prompt.contains("permission") {
                    awaiting_permission = true;
                    write(
                        json!({"jsonrpc":"2.0","id":900,"method":"session/request_permission","params":{
                            "sessionId":"mock-session",
                            "subject":{"type":"command","command":"echo permission","cwd":"/tmp"},
                            "options":[
                                {"optionId":"reject","name":"Reject","kind":"reject_once"},
                                {"optionId":"allow","name":"Allow","kind":"allow_once"}
                            ]
                        }}),
                    );
                } else {
                    emit_completion(&pending_prompt);
                }
            }
            "session/cancel" => {
                write(json!({"jsonrpc":"2.0","method":"session/update","params":{
                    "sessionId":"mock-session",
                    "update":{"sessionUpdate":"state_update","state":"idle","stopReason":"cancelled"}
                }}));
            }
            _ => {}
        }
    }
}

fn emit_completion(prompt: &str) {
    write(json!({"jsonrpc":"2.0","method":"session/update","params":{
        "sessionId":"mock-session",
        "update":{"sessionUpdate":"tool_call_update","toolCallId":"tool-1","name":"shell","title":"Run shell command","kind":"execute","status":"in_progress"}
    }}));
    write(json!({"jsonrpc":"2.0","method":"session/update","params":{
        "sessionId":"mock-session",
        "update":{"sessionUpdate":"tool_call_update","toolCallId":"tool-1","name":"shell","title":"Run shell command","kind":"execute","status":"completed"}
    }}));
    let response = format!("acp mock: {prompt}");
    let split = response.len().div_ceil(2);
    for chunk in [&response[..split], &response[split..]] {
        if !chunk.is_empty() {
            write(json!({"jsonrpc":"2.0","method":"session/update","params":{
                "sessionId":"mock-session",
                "update":{"sessionUpdate":"agent_message_chunk","messageId":"assistant-1","content":{"type":"text","text":chunk}}
            }}));
        }
    }
    write(json!({"jsonrpc":"2.0","method":"session/update","params":{
        "sessionId":"mock-session",
        "update":{"sessionUpdate":"state_update","state":"idle","stopReason":"end_turn"}
    }}));
}
