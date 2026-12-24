use super::mock_script::Script;
use super::{SESSION, finish, text_chunk, update, write};
use serde_json::{Value, json};
use std::io::Write;

#[derive(Default)]
pub(super) struct Agent {
    pub(super) prompt_id: Value,
    pub(super) prompt: String,
    pub(super) model: Option<String>,
    pub(super) mode: String,
    pub(super) effort: Option<String>,
    pub(super) forms: bool,
    pub(super) follows_sub_agents: bool,
    pub(super) asked_for_state: bool,
    pub(super) opencode: bool,
    pub(super) cwd: String,
    pub(super) cwd_fixture_writes: usize,
    pub(super) steering: bool,
    pub(super) waiting: bool,
    pub(super) script: Option<Script>,
    pub(super) added_models: Vec<String>,
}

impl Agent {
    pub(super) fn config_options(&self) -> Value {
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

    pub(super) fn model_option(&self) -> Value {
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

    pub(super) fn mode_option(&self) -> Value {
        json!({"id":"mode","category":"mode","type":"select","currentValue":self.mode,
               "options":[{"value":"build","name":"Build"},{"value":"plan","name":"Plan"}]})
    }

    pub(super) fn report_config(&self) {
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

    pub(super) fn on_response(&mut self, value: &Value) {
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

    pub(super) fn on_prompt(&mut self, id: Value, params: &Value) {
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
