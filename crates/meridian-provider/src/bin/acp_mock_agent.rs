//! Scripted ACP v1 agent used by provider and runtime tests.
//!
//! Prompt keywords select behavior: `permission` asks for approval, `read:<path>`
//! reads a file through the client, `unknown` sends an unsupported request,
//! and `wait` streams one chunk and then blocks until `session/cancel`.
//! With `MOCK_CONFIG_OPTIONS=1` the agent advertises model and mode as
//! `configOptions` selects, like OpenCode, instead of `models`/`modes`.
//! With `MOCK_STEERING=1` it serves `_session/steering`, which answers a
//! waiting turn with `steered: <text>`; without it, steering is unknown.
//! With `MOCK_LATE_CONFIG=1` the `session/new` reply carries only the mode,
//! as Kiro CLI's does, and the models follow in updates: one lists them with
//! `fast` current, and a second switches to the saved default `smart` and adds
//! its reasoning levels. The prompt `add model` then adds a model and reports
//! it mid-session.
//! With `MOCK_SESSION_STORE=<dir>` sessions outlive the process: the agent
//! advertises `loadSession`, remembers each prompt it was given, and reports
//! them all for a prompt ending in `recall`. A prompt ending in `reject` is
//! refused before any output, and one ending in `exit now` kills the agent.
//! `MOCK_LOAD_FAILS=1` makes `session/load` fail.
//! With `MOCK_AUTO_MODE=1` a session starts in a mode of its own choosing, as
//! Claude Code's does, and offers `default` to ask in; `MOCK_SET_MODE_FAILS=1`
//! refuses the switch.
//! The prompt `script:` plays messages the test wrote; see `mock_script`. In
//! one, `$CLIENT` tells whether the client follows sub-agent sessions and asked
//! to be told the agent's state.

use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

#[path = "mock_opencode/mod.rs"]
mod mock_opencode;
#[path = "mock_script/mod.rs"]
mod mock_script;
use mock_script::Script;

const SESSION: &str = "mock-session";

fn write(value: Value) {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &value).unwrap();
    stdout.write_all(b"\n").unwrap();
    stdout.flush().unwrap();
}

fn update(update: Value) {
    write(json!({"jsonrpc":"2.0","method":"session/update","params":{
        "sessionId": SESSION,
        "update": update
    }}));
}

fn text_chunk(text: &str) {
    update(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}));
}

fn finish(prompt_id: &Value, stop_reason: &str) {
    write(json!({"jsonrpc":"2.0","id":prompt_id,"result":{"stopReason":stop_reason}}));
}

#[derive(Default)]
struct Agent {
    prompt_id: Value,
    prompt: String,
    model: Option<String>,
    mode: String,
    effort: Option<String>,
    forms: bool,
    follows_sub_agents: bool,
    asked_for_state: bool,
    opencode: bool,
    cwd: String,
    cwd_fixture_writes: usize,
    steering: bool,
    /// A `wait` prompt is running and can take a steer.
    waiting: bool,
    /// Messages a `script:` prompt plays, where `$SESSION` names the session
    /// and `$PROMPT` the request to answer.
    script: Option<Script>,
    /// Models added by `add model`.
    added_models: Vec<String>,
}

impl Agent {
    fn config_options(&self) -> Value {
        let (default, value, name) = if self.model.as_deref() == Some("smart") {
            ("balanced", "deep", "Deep thinking")
        } else {
            ("quick", "extra", "Extra thinking")
        };
        json!([
            self.model_option(),
            self.mode_option(),
            {"id":"reasoning-custom","category":"thought_level","type":"select","currentValue":self.effort.as_deref().unwrap_or(default),
             "options":[{"group":"levels","name":"Levels","options":[{"value":default,"name":"Default level"},{"value":value,"name":name}]}]}
        ])
    }

    fn model_option(&self) -> Value {
        let mut models = vec![
            json!({"value":"fast","name":"Fast"}),
            json!({"value":"smart","name":"Smart"}),
        ];
        models.extend(
            self.added_models
                .iter()
                .map(|model| json!({"value":model,"name":model})),
        );
        json!({"id":"model","category":"model","type":"select",
               "currentValue":self.model.as_deref().unwrap_or("fast"),"options":models})
    }

    fn mode_option(&self) -> Value {
        json!({"id":"mode","category":"mode","type":"select","currentValue":self.mode,
               "options":[{"value":"build","name":"Build"},{"value":"plan","name":"Plan"}]})
    }

    fn report_config(&self) {
        update(
            json!({"sessionUpdate":"config_option_update","configOptions":self.config_options()}),
        );
    }

    fn completion(&self) {
        update(
            json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Planning "}}),
        );
        update(
            json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"the work"}}),
        );
        update(json!({"sessionUpdate":"plan","entries":[
            {"content":"Inspect workspace","priority":"high","status":"completed"},
            {"content":"Answer","priority":"medium","status":"in_progress"}
        ]}));
        update(
            json!({"sessionUpdate":"tool_call","toolCallId":"tool-1","title":"Run shell command","kind":"execute","status":"pending","rawInput":{"command":"ls"}}),
        );
        update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"tool-1","status":"in_progress"}),
        );
        update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"tool-1","status":"completed","content":[
                {"type":"content","content":{"type":"text","text":"Cargo.toml"}}
            ]}),
        );
        let mut response = format!("acp mock: {}", self.prompt);
        if let Some(model) = &self.model {
            response.push_str(&format!(" [model={model}]"));
        }
        if self.mode != "default" && self.mode != "build" {
            response.push_str(&format!(" [mode={}]", self.mode));
        }
        if let Some(effort) = &self.effort {
            response.push_str(&format!(" [effort={effort}]"));
        }
        let split = response.len().div_ceil(2);
        text_chunk(&response[..split]);
        // Usage lands mid-message, as agents report it after each model call.
        update(
            json!({"sessionUpdate":"usage_update","used":53_000,"size":200_000,
            "cost":{"amount":0.12,"currency":"USD"}}),
        );
        update(json!({"sessionUpdate":"usage_update","size":200_000}));
        if split < response.len() {
            text_chunk(&response[split..]);
        }
        finish(&self.prompt_id, "end_turn");
    }

    fn on_response(&mut self, value: &Value) {
        if let Some(script) = &mut self.script {
            script.receive(value.clone());
            script.play(write);
            return;
        }
        match value.get("id").and_then(Value::as_u64) {
            Some(900) => {
                let outcome = &value["result"]["outcome"];
                match (outcome["outcome"].as_str(), outcome["optionId"].as_str()) {
                    (Some("cancelled"), _) => finish(&self.prompt_id, "cancelled"),
                    (_, Some("allow")) => self.completion(),
                    _ => {
                        text_chunk("permission denied");
                        finish(&self.prompt_id, "end_turn");
                    }
                }
            }
            Some(901) => {
                if let Some(content) = value["result"]["content"].as_str() {
                    text_chunk(&format!("read: {content}"));
                } else {
                    text_chunk(&format!("read failed: {}", value["error"]["message"]));
                }
                finish(&self.prompt_id, "end_turn");
            }
            Some(902) => {
                text_chunk(&format!("unknown rejected: {}", value["error"]["code"]));
                finish(&self.prompt_id, "end_turn");
            }
            Some(903) => {
                let result = &value["result"];
                let expected = if self.opencode {
                    json!({"q0":["sqlite","postgres"],"q0_custom":"Both in tests","q1_custom":"Canary"})
                } else {
                    json!({"question_0":["sqlite","postgres"],"question_0_custom":"Both in tests","question_1_custom":"Canary"})
                };
                let text = match result["action"].as_str() {
                    Some("accept") if result["content"] == expected => {
                        "Question answered correctly"
                    }
                    Some("decline") => "Question skipped",
                    Some("cancel") => {
                        finish(&self.prompt_id, "cancelled");
                        return;
                    }
                    _ => "Incorrect answer envelope",
                };
                update(
                    json!({"sessionUpdate":"tool_call_update","toolCallId":"question-tool","status":"completed",
                    "rawOutput":result["content"], "content":[{"type":"content","content":{"type":"text","text":"The tool echoed the answers"}}]}),
                );
                text_chunk(text);
                finish(&self.prompt_id, "end_turn");
            }
            _ => {}
        }
    }

    fn on_prompt(&mut self, id: Value, params: &Value) {
        self.prompt_id = id;
        self.prompt = params["prompt"][0]["text"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        let prompt = self.prompt.clone();
        let client = format!(
            "follows: {}, state: {}",
            self.follows_sub_agents, self.asked_for_state
        );
        let names = [
            ("$CLIENT", client.as_str()),
            ("$SESSION", SESSION),
            ("\"$PROMPT\"", &self.prompt_id.to_string()),
        ];
        if let Some(script) = Script::parse(&prompt, &names, self.script.take()) {
            self.script.insert(script).play(write);
            return;
        }
        if let Some(contents) = prompt.strip_prefix("write cwd fixture:") {
            assert_eq!(
                std::fs::canonicalize(&self.cwd).unwrap(),
                std::env::current_dir().unwrap().canonicalize().unwrap(),
                "the ACP session and process must use the same directory",
            );
            use std::fs::OpenOptions;
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open("cwd-fixture.txt")
                .unwrap();
            writeln!(file, "{contents}").unwrap();
            self.cwd_fixture_writes += 1;
            text_chunk(&self.cwd_fixture_writes.to_string());
            finish(&self.prompt_id, "end_turn");
        } else if prompt.starts_with("inspect attachment fixture") {
            let images = std::env::var_os("MOCK_IMAGE_INPUT").is_some();
            let blocks = params["prompt"].as_array().unwrap();
            assert_eq!(blocks.len(), if images { 2 } else { 1 });
            if images {
                assert_eq!(
                    blocks[1],
                    json!({"type":"image","mimeType":"image/png","data":"iVBORw0KGgo="})
                );
            }
            let line = prompt
                .lines()
                .find(|line| line.starts_with("- \"details.txt\": "))
                .unwrap();
            let path: String = serde_json::from_str(line.split_once(": ").unwrap().1).unwrap();
            write(
                json!({"jsonrpc":"2.0","id":901,"method":"fs/read_text_file",
                "params":{"sessionId":SESSION,"path":path}}),
            );
        } else if prompt.starts_with("question") {
            assert!(
                self.forms,
                "Agent only exposes questions to clients with forms"
            );
            let (tool, method, first, second) = if self.opencode {
                ("question", "elicitation/create", "q0", "q1")
            } else {
                (
                    "AskUserQuestion",
                    "session/create_elicitation",
                    "question_0",
                    "question_1",
                )
            };
            let mut schema = json!({"type":"object","properties":{
                (first):{"title":"Database","description":"Which databases?","type":"array","items":{"anyOf":[
                    {"const":"sqlite","title":"SQLite","description":"Embedded"},
                    {"const":"postgres","title":"Postgres","description":"Relational"}
                ]}},
                (format!("{first}_custom")):{"type":"string","title":"Other"},
                (second):{"title":"Rollout","description":"How should we ship?","type":"string","oneOf":[
                    {"const":"gradual","title":"Gradual"},{"const":"all","title":"All users"}
                ]},
                (format!("{second}_custom")):{"type":"string","title":"Other"}
            }});
            if prompt == "question unsupported" {
                schema["properties"]["number"] = json!({"type":"integer"});
            }
            update(
                json!({"sessionUpdate":"tool_call","name":tool,"toolCallId":"question-tool","title":"Asking for your input","status":"pending"}),
            );
            write(json!({"jsonrpc":"2.0","id":903,"method":method,"params":{
                "sessionId":SESSION,"toolCallId":"question-tool","mode":"form","message":"Help me choose the rollout.",
                "requestedSchema":schema
            }}));
        } else if prompt.contains("permission") {
            write(
                json!({"jsonrpc":"2.0","id":900,"method":"session/request_permission","params":{
                    "sessionId": SESSION,
                    "toolCall":{"toolCallId":"tool-perm","title":"Run echo permission","kind":"execute"},
                    "options":[
                        {"optionId":"reject","name":"Reject","kind":"reject_once"},
                        {"optionId":"allow","name":"Allow","kind":"allow_once"}
                    ]
                }}),
            );
        } else if let Some(path) = prompt.strip_prefix("read:") {
            write(
                json!({"jsonrpc":"2.0","id":901,"method":"fs/read_text_file","params":{
                    "sessionId": SESSION, "path": path.trim()
                }}),
            );
        } else if prompt.contains("unknown") {
            write(json!({"jsonrpc":"2.0","id":902,"method":"x/unsupported","params":{}}));
        } else if prompt.contains("wait") {
            if prompt.contains("tool") {
                update(
                    json!({"sessionUpdate":"tool_call","toolCallId":"tool-1","title":"Run long command","kind":"execute","status":"in_progress"}),
                );
            }
            text_chunk("waiting");
            self.waiting = true;
        } else if prompt == "add model" {
            self.added_models.push("huge".to_owned());
            self.report_config();
            self.completion();
        } else if prompt.starts_with("Create a concise title") {
            let response = format!("Mock conversation title [mode={}]", self.mode);
            let split = response.len().div_ceil(2);
            text_chunk(&response[..split]);
            text_chunk(&response[split..]);
            finish(&self.prompt_id, "end_turn");
        } else {
            self.completion();
        }
    }
}

/// Where the one mock session keeps what it was told.
fn session_store() -> Option<std::path::PathBuf> {
    std::env::var_os("MOCK_SESSION_STORE").map(|dir| std::path::Path::new(&dir).join(SESSION))
}

/// Reloads the session, replaying its history first as real agents do.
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

/// Records a prompt in a stored session. True when the prompt was one of the
/// stored-session commands and has been answered.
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

/// Public so end-to-end tests in other crates can run this agent as a child
/// of their own test binary.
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
            "initialize" => {
                agent.forms = params["clientCapabilities"]["elicitation"]["form"].is_object();
                agent.follows_sub_agents = params["clientCapabilities"]["subagents"].is_object();
                let name = if agent.opencode || as_opencode.is_some() {
                    "OpenCode"
                } else {
                    "meridian-acp-mock"
                };
                eprintln!("mock agent initializing");
                write(json!({"jsonrpc":"2.0","id":id,"result":{
                    "protocolVersion":1,
                    "agentCapabilities":{"loadSession":session_store().is_some(),"promptCapabilities":{"image":std::env::var_os("MOCK_IMAGE_INPUT").is_some()}},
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
            // A sub-agent is cancelled by its own session, and the agent's
            // turn goes on. The script is told which.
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
