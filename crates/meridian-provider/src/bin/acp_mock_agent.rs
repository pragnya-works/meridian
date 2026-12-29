#[path = "acp_mock_agent/agent.rs"]
mod agent;
#[path = "mock_opencode/mod.rs"]
mod mock_opencode;
#[path = "mock_script/mod.rs"]
mod mock_script;

use agent::Agent;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

const SESSION: &str = "mock-session";
static FORKED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
static CURSORS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn session() -> &'static str {
    FORKED.get().map_or(SESSION, String::as_str)
}

fn write(value: Value) {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &value).unwrap();
    stdout.write_all(b"\n").unwrap();
    stdout.flush().unwrap();
}

fn update(update: Value) {
    write(json!({"jsonrpc":"2.0","method":"session/update","params":{
        "sessionId": session(),
        "update": update
    }}));
}

fn text_chunk(text: &str) {
    update(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}));
}

fn finish(prompt_id: &Value, stop_reason: &str) {
    write(json!({"jsonrpc":"2.0","id":prompt_id,"result":{"stopReason":stop_reason}}));
}

fn session_store() -> Option<std::path::PathBuf> {
    std::env::var_os("MOCK_SESSION_STORE").map(|dir| std::path::Path::new(&dir).join(session()))
}

fn fork_session(id: Value, params: &Value) {
    let source = session_store().and_then(|store| std::fs::read_to_string(store).ok());
    let cursor = params["cursorId"].as_str().unwrap_or_default();
    let kept = cursor
        .strip_prefix("before:")
        .and_then(|count| count.parse::<usize>().ok());
    let fails = std::env::var_os("MOCK_FORK_FAILS").is_some();
    let (Some(source), Some(kept), false) = (source, kept, fails) else {
        write(json!({"jsonrpc":"2.0","id":id,
            "error":{"code":-32602,"message":"no such cursor"}}));
        return;
    };
    let forked = FORKED.get_or_init(|| format!("{SESSION}-fork"));
    let memory = source
        .split_inclusive('\u{1e}')
        .take(kept)
        .collect::<String>();
    if let Some(store) = session_store() {
        std::fs::write(store, memory).ok();
    }
    write(json!({"jsonrpc":"2.0","id":id,"result":{"sessionId": forked}}));
}

fn load_session(id: Value) {
    let saved = session_store().filter(|store| store.exists());
    if saved.is_none() || std::env::var_os("MOCK_LOAD_FAILS").is_some() {
        write(json!({"jsonrpc":"2.0","id":id,
            "error":{"code":-32002,"message":"session not found"}}));
        return;
    }
    text_chunk("replayed history");
    write(json!({"jsonrpc":"2.0","id":id,"result":{}}));
}

fn remember(id: &Value, params: &Value) -> bool {
    let Some(store) = session_store() else {
        return false;
    };
    let text = params["prompt"][0]["text"].as_str().unwrap_or_default();
    if text.ends_with("reject") {
        write(json!({"jsonrpc":"2.0","id":id,
            "error":{"code":-32000,"message":"quota exceeded"}}));
        return true;
    }
    let mut memory = std::fs::read_to_string(&store).unwrap_or_default();
    if CURSORS.load(std::sync::atomic::Ordering::Relaxed) {
        let cursor = format!("before:{}", memory.matches('\u{1e}').count());
        update(json!({"sessionUpdate":"cursor_update","cursorId":cursor,
            "capabilities":{"fork":{}}}));
    }
    memory.push_str(text);
    memory.push('\u{1e}');
    std::fs::write(&store, &memory).ok();
    if text.ends_with("exit now") {
        std::process::abort();
    }
    if !text.ends_with("recall") {
        return false;
    }
    text_chunk(&format!("remembered: {memory}"));
    finish(id, "end_turn");
    true
}

pub fn main() {
    let late_config = std::env::var_os("MOCK_LATE_CONFIG").is_some();
    let config_options = late_config || std::env::var("MOCK_CONFIG_OPTIONS").is_ok();
    let mut agent = Agent {
        mode: match () {
            () if config_options => "build",
            () if std::env::var_os("MOCK_AUTO_MODE").is_some() => "auto",
            () => "default",
        }
        .to_owned(),
        opencode: std::env::var_os("MOCK_OPENCODE_QUESTIONS").is_some(),
        steering: std::env::var_os("MOCK_STEERING").is_some(),
        ..Agent::default()
    };
    let mut as_opencode = mock_opencode::OpenCode::from_env();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(method) = value.get("method").and_then(Value::as_str) else {
            agent.on_response(&value);
            continue;
        };
        let id = value.get("id").cloned();
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        if method == "session/new" || method == "session/load" {
            agent.cwd = params["cwd"].as_str().unwrap().to_owned();
            let asked = &params["_meta"]["claudeCode"]["emitRawSDKMessages"];
            agent.asked_for_state = asked[0]["subtype"] == "session_state_changed";
        }
        if method == "session/new"
            && let Some(store) = session_store()
        {
            std::fs::write(store, "").ok();
        }
        if let Some(opencode) = &mut as_opencode
            && opencode.handle(method, id.as_ref(), &params, agent.script.as_mut(), write)
        {
            continue;
        }
        match method {
            "session/load" => load_session(id.unwrap_or(Value::Null)),
            "session/fork" => fork_session(id.unwrap_or(Value::Null), &params),
            "initialize" => {
                agent.forms = params["clientCapabilities"]["elicitation"]["form"].is_object();
                agent.follows_sub_agents = params["clientCapabilities"]["subagents"].is_object();
                let cursors = params["clientCapabilities"]["session"]["cursors"].is_object();
                CURSORS.store(cursors, std::sync::atomic::Ordering::Relaxed);
                let name = if agent.opencode || as_opencode.is_some() {
                    "OpenCode"
                } else {
                    "meridian-acp-mock"
                };
                eprintln!("mock agent initializing");
                write(json!({"jsonrpc":"2.0","id":id,"result":{
                    "protocolVersion":1,
                    "agentCapabilities":{"loadSession":session_store().is_some(),
                        "sessionCapabilities":{"fork":{}},"promptCapabilities":{"image":std::env::var_os("MOCK_IMAGE_INPUT").is_some()}},
                    "authMethods":[],
                    "agentInfo":{"name":name,"version":"0.2.0"},
                    "_meta":{"steering":{"supported":agent.steering}}
                }}));
            }
            "session/new" if late_config => {
                write(json!({"jsonrpc":"2.0","id":id,"result":{
                    "sessionId": SESSION,
                    "configOptions":[agent.mode_option()]
                }}));
                update(json!({"sessionUpdate":"config_option_update",
                              "configOptions":[agent.mode_option(), agent.model_option()]}));
                agent.model = Some("smart".to_owned());
                agent.report_config();
            }
            "session/new" if config_options => write(json!({"jsonrpc":"2.0","id":id,"result":{
                "sessionId": SESSION,
                "configOptions":agent.config_options()
            }})),
            "session/set_config_option" => {
                let value = params["value"].as_str().map(str::to_owned);
                match params["configId"].as_str() {
                    Some("model") => {
                        agent.model = value;
                        agent.effort = None;
                    }
                    Some("mode") => agent.mode = value.unwrap_or_default(),
                    Some("reasoning-custom") => agent.effort = value,
                    _ => {}
                }
                write(
                    json!({"jsonrpc":"2.0","id":id,"result":{"configOptions":agent.config_options()}}),
                );
            }
            "session/new" => write(json!({"jsonrpc":"2.0","id":id,"result":{
                "sessionId": SESSION,
                "models":{"currentModelId":"fast","availableModels":[
                    {"modelId":"fast","name":"Fast"},{"modelId":"smart","name":"Smart"}
                ]},
                "modes":{"currentModeId":agent.mode,"availableModes":[
                    {"id":"default","name":"Default"},{"id":"plan","name":"Plan"},
                    {"id":"auto","name":"Auto"}
                ]}
            }})),
            "session/set_model" => {
                agent.model = params["modelId"].as_str().map(str::to_owned);
                write(json!({"jsonrpc":"2.0","id":id,"result":{}}));
            }
            "session/set_mode" if std::env::var_os("MOCK_SET_MODE_FAILS").is_some() => {
                write(json!({"jsonrpc":"2.0","id":id,
                    "error":{"code":-32603,"message":"mode refused"}}));
            }
            "session/set_mode" => {
                agent.mode = params["modeId"].as_str().unwrap_or("default").to_owned();
                write(json!({"jsonrpc":"2.0","id":id,"result":{}}));
            }
            "session/prompt" => {
                let id = id.unwrap_or(Value::Null);
                if !remember(&id, &params) {
                    agent.on_prompt(id, &params);
                }
            }
            "session/cancel" if params["sessionId"] != SESSION => {
                if let Some(script) = &mut agent.script {
                    script.receive(json!({"cancel": params["sessionId"]}));
                    script.play(write);
                }
            }
            "session/cancel" => {
                agent.waiting = false;
                if let Some(script) = &mut agent.script {
                    script.receive(json!({"cancel": true}));
                    script.play(write);
                } else if !agent.prompt.contains("permission")
                    && !agent.prompt.starts_with("question")
                {
                    finish(&agent.prompt_id, "cancelled");
                }
            }
            "_session/steering" if agent.steering => {
                assert_eq!(
                    params["_meta"]["steering"]["idleBehavior"], "promptRequired",
                    "Meridian keeps the prompt lifecycle for idle steers"
                );
                if agent.waiting {
                    agent.waiting = false;
                    write(json!({"jsonrpc":"2.0","id":id,"result":{"outcome":"injected"}}));
                    let text = params["prompt"][0]["text"].as_str().unwrap_or("");
                    text_chunk(&format!("steered: {text}"));
                    finish(&agent.prompt_id, "end_turn");
                } else {
                    write(json!({"jsonrpc":"2.0","id":id,"result":{
                        "outcome":"promptRequired","reason":"noRunningTurn"
                    }}));
                }
            }
            "crash" => std::process::exit(3),
            _ => {
                if let Some(id) = id {
                    write(
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"method not found"}}),
                    );
                }
            }
        }
    }
}
