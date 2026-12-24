//! Scripted `codex app-server` used by provider tests.
//!
//! Prompt keywords select behavior: `approve` and `patch` request command and
//! file-change approval, `wait` streams one delta and blocks until
//! `turn/interrupt`, `fail` ends the turn with an error, `early` completes the
//! turn before answering `turn/start`, `unknown` sends an unsupported request,
//! `crash` exits mid-turn, and `script:` plays messages the test wrote (see
//! `mock_script`), where `$ROOT` and `$TURN` name the thread and turn. During
//! one, the threads `gone` and `stuck` cannot be interrupted, the messages
//! listed in `steer_refusal` cannot be delivered, `another turn` is taken by a
//! turn nobody meant, and sub-agents whose threads start with `kept-` take
//! input from their agent alone, which for `kept-refused` starts no turn to
//! pass it on. Like Codex, it says when the agent reads what it is sent: at
//! once, or for `kept-slow` only when the script waits again. Replies echo the policy, model, and thread so tests
//! can see what the client sent.

use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::{self, BufRead, Write};

#[path = "mock_script/mod.rs"]
mod mock_script;
use mock_script::Script;

fn write(value: Value) {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &value).unwrap();
    stdout.write_all(b"\n").unwrap();
    stdout.flush().unwrap();
}

/// Whether a request names a sub-agent that only its agent can write to.
fn keeps_to_agent(params: &Value) -> bool {
    let thread = params["threadId"].as_str();
    thread.is_some_and(|thread| thread.starts_with("kept-"))
}

/// How Codex turns down the message `text`, as error code and message.
fn steer_refusal(text: &str, params: &Value) -> Option<(i32, &'static str)> {
    match text {
        _ if keeps_to_agent(params) => Some((
            -32600,
            "direct app-server input is not allowed for multi-agent v2 sub-agents",
        )),
        "too late" => Some((-32600, "no active turn to steer")),
        "next turn" => Some((-32600, "expected active turn id a but found b")),
        "review" => Some((-32600, "a review turn does not accept steering")),
        "too long" => Some((-32600, "input is too long")),
        "refused" => Some((-32603, "internal error")),
        _ => None,
    }
}

/// The agent of a thread reads what the client sent it.
fn reads(thread: &Value, turn: &Value, client_id: &Value) {
    let item = json!({ "type": "userMessage", "id": format!("read-{client_id}"),
        "clientId": client_id, "content": [] });
    for method in ["item/started", "item/completed"] {
        notify(
            method,
            json!({ "threadId": thread, "turnId": turn, "item": item }),
        );
    }
}

fn notify(method: &str, params: Value) {
    write(json!({ "method": method, "params": params }));
}

struct Turn {
    thread: String,
    id: String,
    suffix: String,
    summarize: bool,
}

impl Turn {
    fn params(&self, extra: Value) -> Value {
        let mut params = json!({ "threadId": self.thread, "turnId": self.id });
        if let (Some(params), Value::Object(extra)) = (params.as_object_mut(), extra) {
            params.extend(extra);
        }
        params
    }

    fn started(&self) {
        notify(
            "turn/started",
            json!({ "threadId": self.thread, "turn": { "id": self.id, "status": "inProgress", "items": [] } }),
        );
    }

    fn completed(&self, status: &str, error: Value) {
        notify(
            "turn/completed",
            json!({ "threadId": self.thread, "turn": {
                "id": self.id, "status": status, "error": error, "items": []
            }}),
        );
    }

    fn message(&self, id: &str, text: &str) {
        notify(
            "item/started",
            self.params(json!({ "item": { "type": "agentMessage", "id": id, "text": "" } })),
        );
        let split = text.len().div_ceil(2);
        notify(
            "item/agentMessage/delta",
            self.params(json!({ "itemId": id, "delta": &text[..split] })),
        );
        notify(
            "item/completed",
            self.params(json!({ "item": { "type": "agentMessage", "id": id, "text": text } })),
        );
    }

    fn command(&self, id: &str, command: &str, status: &str, output: Option<&str>) {
        let method = if status == "inProgress" {
            "item/started"
        } else {
            "item/completed"
        };
        notify(
            method,
            self.params(json!({ "item": {
                "type": "commandExecution", "id": id, "command": command, "cwd": "/work",
                "status": status, "commandActions": [], "aggregatedOutput": output,
                "exitCode": if status == "completed" { json!(0) } else { Value::Null },
            }})),
        );
    }

    /// An agent that was done passes a message on in a turn of its own.
    fn pass_on(&self, to: &str, client_id: &Value) {
        self.started();
        reads(&json!(self.thread), &json!(self.id), client_id);
        notify(
            "item/completed",
            self.params(json!({ "item": {
                "type": "subAgentActivity", "id": "pass", "kind": "interacted",
                "agentThreadId": to, "agentPath": format!("/root/{to}"),
            }})),
        );
        self.completed("completed", Value::Null);
    }

    fn completion(&self, prompt: &str) {
        let reasoning = self.params(json!({ "itemId": "r-1" }));
        notify(
            "item/started",
            self.params(json!({ "item": { "type": "reasoning", "id": "r-1" } })),
        );
        let (summary, content) = if self.summarize {
            (json!(["Planning", "carefully"]), json!(["raw thoughts"]))
        } else {
            (json!([]), json!([]))
        };
        for (method, delta) in [
            ("item/reasoning/summaryTextDelta", "Planning"),
            ("item/reasoning/textDelta", "raw thoughts"),
            ("item/reasoning/summaryPartAdded", ""),
            ("item/reasoning/summaryTextDelta", "carefully"),
        ]
        .into_iter()
        .filter(|_| self.summarize)
        {
            let mut params = reasoning.clone();
            params["delta"] = json!(delta);
            notify(method, params);
        }
        notify(
            "item/completed",
            self.params(json!({ "item": {
                "type": "reasoning", "id": "r-1", "summary": summary, "content": content
            }})),
        );
        // A delta that trails the completion must not reopen the thought.
        let mut late = reasoning.clone();
        late["delta"] = json!(" again");
        notify("item/reasoning/summaryTextDelta", late);
        notify(
            "turn/plan/updated",
            self.params(json!({ "plan": [
                { "step": "Inspect workspace", "status": "completed" },
                { "step": "Answer", "status": "inProgress" }
            ]})),
        );
        self.command("cmd-ls", "ls", "inProgress", None);
        notify(
            "item/commandExecution/outputDelta",
            self.params(json!({ "itemId": "cmd-ls", "delta": "Cargo.toml\n" })),
        );
        self.command("cmd-ls", "ls", "completed", Some("Cargo.toml\n"));
        // Traffic for a thread with no active turn must be dropped.
        notify(
            "item/agentMessage/delta",
            json!({ "threadId": "thr-other", "turnId": "turn-x", "itemId": "m", "delta": "LEAK" }),
        );
        let breakdown = |total: u64| {
            json!({ "totalTokens": total, "inputTokens": total, "cachedInputTokens": 0,
                    "outputTokens": 0, "reasoningOutputTokens": 0 })
        };
        notify(
            "thread/tokenUsage/updated",
            self.params(json!({ "tokenUsage": {
                "total": breakdown(90_000), "last": breakdown(30_000), "modelContextWindow": 258_400
            }})),
        );
        // A count Codex cannot have meant is dropped, not shown as zero.
        notify(
            "thread/tokenUsage/updated",
            self.params(json!({ "tokenUsage": { "total": {}, "last": { "totalTokens": -1 } } })),
        );
        let response = if prompt.starts_with("Create a concise title") {
            format!("codex title{}", self.suffix)
        } else {
            format!("codex mock: {prompt}{}", self.suffix)
        };
        self.message("msg-1", &response);
        self.completed("completed", Value::Null);
    }
}

enum Pending {
    Approval(Turn, &'static str),
    Unknown(Turn),
    Question(Turn),
}

#[derive(Default)]
struct Server {
    initialized: bool,
    experimental: bool,
    next_thread: u32,
    next_turn: u32,
    resumed: HashSet<String>,
    ephemeral: HashSet<String>,
    pending: Option<Pending>,
    waiting: Option<Turn>,
    script: Option<Script>,
}

fn assert_image_attachment(input: &Value) {
    assert_eq!(input.as_array().unwrap().len(), 2);
    assert_eq!(input[1]["type"], "localImage");
    let path = input[1]["path"].as_str().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"\x89PNG\r\n\x1a\n");
}

impl Server {
    fn tell_script(&mut self, message: Value) {
        if let Some(script) = &mut self.script {
            script.receive(message);
            script.play(write);
        }
    }

    fn on_turn_start(&mut self, id: Value, params: &Value) {
        self.next_turn += 1;
        let thread = params["threadId"].as_str().unwrap_or("").to_owned();
        let prompt = params["input"][0]["text"].as_str().unwrap_or("").to_owned();
        if prompt.starts_with("wait\n\nAttached files") {
            assert_image_attachment(&params["input"]);
        }
        let mut suffix = format!(
            " [approval={} sandbox={}",
            params["approvalPolicy"].as_str().unwrap_or("-"),
            params["sandboxPolicy"]["type"].as_str().unwrap_or("-"),
        );
        for key in ["model", "effort"] {
            if let Some(value) = params[key].as_str() {
                suffix.push_str(&format!(" {key}={value}"));
            }
        }
        if self.resumed.contains(&thread) {
            suffix.push_str(" resumed");
        }
        if self.ephemeral.contains(&thread) {
            suffix.push_str(" ephemeral");
        }
        suffix.push_str(&format!(" thread={thread}]"));
        let turn = Turn {
            thread,
            id: format!("turn-{}", self.next_turn),
            suffix,
            summarize: matches!(
                params["summary"].as_str(),
                Some("auto" | "concise" | "detailed")
            ),
        };
        let respond = |turn: &Turn| {
            write(
                json!({ "id": id, "result": { "turn": { "id": turn.id, "status": "inProgress", "items": [] } } }),
            );
        };
        if let Some((_, to)) = prompt.split_once("Pass it on to /root/") {
            let to = to.split_whitespace().next().unwrap_or_default();
            if to == "kept-refused" {
                write(json!({ "id": id, "error": { "code": -32600, "message": "busy" } }));
            } else {
                respond(&turn);
                turn.pass_on(to, &params["clientUserMessageId"]);
            }
            self.tell_script(json!({ "resumed": prompt }));
            return;
        }
        let names = [("$ROOT", turn.thread.as_str()), ("$TURN", turn.id.as_str())];
        if let Some(script) = Script::parse(&prompt, &names, self.script.take()) {
            respond(&turn);
            turn.started();
            self.script.insert(script).play(write);
            return;
        }
        if prompt.contains("early") {
            turn.started();
            turn.message("msg-early", "early bird");
            turn.completed("completed", Value::Null);
            respond(&turn);
            return;
        }
        respond(&turn);
        turn.started();
        if prompt.contains("crash") {
            std::process::exit(3);
        } else if prompt.starts_with("question") {
            assert!(self.experimental, "question requires experimental API");
            assert_eq!(params["collaborationMode"]["mode"], "plan");
            assert_eq!(
                params["collaborationMode"]["settings"]["model"],
                "gpt-smart"
            );
            let request_id = json!("ask-1");
            write(
                json!({ "id": request_id, "method": "item/tool/requestUserInput", "params":
                turn.params(json!({ "itemId": "question-1", "isBlocking": true, "questions": [
                    {"id":"storage","header":"Storage","question":"Which database?",
                     "options":[{"label":"Postgres","description":"Shared and relational"},{"label":"SQLite","description":"Embedded"}]},
                    {"id":"rollout","header":"Rollout","question":"How should we ship it?","isOther":true,
                     "options":[{"label":"Gradual","description":"Stage a rollout"}]}
                ], "autoResolutionMs": if prompt == "question timeout" { json!(0) } else { Value::Null } })) }),
            );
            if prompt == "question withdraw" {
                notify(
                    "serverRequest/resolved",
                    turn.params(json!({"requestId":request_id})),
                );
                self.waiting = Some(turn);
            } else {
                self.pending = Some(Pending::Question(turn));
            }
        } else if prompt.contains("approve") {
            turn.command("cmd-rm", "rm -rf build", "inProgress", None);
            write(
                json!({ "id": 900, "method": "item/commandExecution/requestApproval", "params":
                turn.params(json!({ "itemId": "cmd-rm", "command": "rm -rf build",
                    "reason": "cleans the build", "startedAtMs": 0 })) }),
            );
            self.pending = Some(Pending::Approval(turn, "command"));
        } else if prompt.contains("patch") {
            notify(
                "item/started",
                turn.params(json!({ "item": {
                    "type": "fileChange", "id": "patch-1", "status": "inProgress",
                    "changes": [{ "path": "src/lib.rs", "kind": { "type": "update" }, "diff": "-a\n+b\n" }]
                }})),
            );
            write(
                json!({ "id": 901, "method": "item/fileChange/requestApproval", "params":
                turn.params(json!({ "itemId": "patch-1", "startedAtMs": 0 })) }),
            );
            self.pending = Some(Pending::Approval(turn, "patch"));
        } else if prompt.contains("unknown") {
            write(
                json!({ "id": 902, "method": "x/unsupported", "params": turn.params(json!({})) }),
            );
            self.pending = Some(Pending::Unknown(turn));
        } else if prompt.contains("wait") {
            notify(
                "item/started",
                turn.params(
                    json!({ "item": { "type": "agentMessage", "id": "msg-wait", "text": "" } }),
                ),
            );
            notify(
                "item/agentMessage/delta",
                turn.params(json!({ "itemId": "msg-wait", "delta": "waiting" })),
            );
            turn.command("cmd-sleep", "sleep 100", "inProgress", None);
            self.waiting = Some(turn);
        } else if prompt.contains("fail") {
            let error = json!({ "message": "model exploded" });
            notify(
                "error",
                turn.params(json!({ "error": { "message": "retrying" }, "willRetry": true })),
            );
            notify(
                "error",
                turn.params(json!({ "error": error, "willRetry": false })),
            );
            turn.completed("failed", Value::Null);
        } else {
            turn.completion(&prompt);
        }
    }

    fn on_response(&mut self, value: &Value) {
        if let Some(script) = &mut self.script {
            script.receive(value.clone());
            script.play(write);
            return;
        }
        match self.pending.take() {
            Some(Pending::Approval(turn, what)) => {
                let decision = value["result"]["decision"]
                    .as_str()
                    .unwrap_or("?")
                    .to_owned();
                if decision == "cancel" {
                    turn.completed("interrupted", Value::Null);
                    return;
                }
                if what == "command" {
                    let status = if decision.starts_with("accept") {
                        "completed"
                    } else {
                        "declined"
                    };
                    turn.command("cmd-rm", "rm -rf build", status, None);
                }
                turn.message("msg-2", &format!("decision={decision}{}", turn.suffix));
                turn.completed("completed", Value::Null);
            }
            Some(Pending::Unknown(turn)) => {
                turn.message(
                    "msg-3",
                    &format!("unknown rejected: {}", value["error"]["code"]),
                );
                turn.completed("completed", Value::Null);
            }
            Some(Pending::Question(turn)) => {
                let answers = &value["result"]["answers"];
                let result = if *answers
                    == json!({"storage":{"answers":["SQLite"]},"rollout":{"answers":["Canary\nthen expand"]}})
                {
                    "Question answered correctly"
                } else if *answers == json!({}) {
                    "Question skipped"
                } else {
                    "Incorrect answer envelope"
                };
                notify(
                    "serverRequest/resolved",
                    turn.params(json!({"requestId":value["id"]})),
                );
                turn.message("question-result", result);
                turn.completed("completed", Value::Null);
            }
            None => {}
        }
    }

    fn on_request(&mut self, id: Value, method: &str, params: &Value) {
        if method != "initialize" && !self.initialized {
            write(json!({ "id": id, "error": { "code": -32002, "message": "Not initialized" } }));
            return;
        }
        match method {
            "initialize" => {
                self.experimental = params["capabilities"]["experimentalApi"] == true;
                write(json!({ "id": id, "result": { "userAgent": "codex-mock/0.1" } }));
            }
            "model/list" => {
                let page = if params["cursor"].as_str() == Some("page-2") {
                    json!({ "data": [{ "id": "gpt-smart", "model": "gpt-smart", "displayName": "GPT Smart", "description": "Deep work", "hidden": false, "isDefault": true, "defaultReasoningEffort": "medium", "supportedReasoningEfforts": [
                            { "reasoningEffort": "low", "description": "Light reasoning" },
                            { "reasoningEffort": "medium", "description": "Balanced reasoning" },
                            { "reasoningEffort": "high", "description": "Deep reasoning" }
                        ] }], "nextCursor": null })
                } else {
                    json!({ "data": [
                        { "id": "gpt-fast", "model": "gpt-fast", "displayName": "GPT Fast", "hidden": false },
                        { "id": "gpt-secret", "model": "gpt-secret", "displayName": "Secret", "hidden": true }
                    ], "nextCursor": "page-2" })
                };
                write(json!({ "id": id, "result": page }));
            }
            "thread/start" => {
                self.next_thread += 1;
                let thread = format!("thr-{}", self.next_thread);
                if params["ephemeral"].as_bool() == Some(true) {
                    self.ephemeral.insert(thread.clone());
                }
                write(json!({ "id": id, "result": {
                    "thread": { "id": thread }, "model": params["model"].as_str().unwrap_or("gpt-smart"),
                    "approvalPolicy": params["approvalPolicy"], "cwd": params["cwd"]
                }}));
            }
            "thread/resume" if std::env::var_os("MOCK_RESUME_FAILS").is_some() => write(
                json!({ "id": id, "error": { "code": -32600, "message": "no rollout found" } }),
            ),
            "thread/resume" => {
                let thread = params["threadId"].as_str().unwrap_or("").to_owned();
                self.resumed.insert(thread.clone());
                write(json!({ "id": id, "result": { "thread": { "id": thread } } }));
            }
            "thread/unsubscribe" => write(json!({ "id": id, "result": {} })),
            "turn/start" => self.on_turn_start(id, params),
            "turn/steer" if self.script.is_some() && self.waiting.is_none() => {
                let text = params["input"][0]["text"].as_str().unwrap_or_default();
                let refusal = steer_refusal(text, params);
                let turn = &params["expectedTurnId"];
                write(match refusal {
                    Some((code, message)) => {
                        json!({ "id": id, "error": { "code": code, "message": message } })
                    }
                    None if text == "another turn" => {
                        json!({ "id": id, "result": { "turnId": text } })
                    }
                    None => json!({ "id": id, "result": { "turnId": turn } }),
                });
                let read = || reads(&params["threadId"], turn, &params["clientUserMessageId"]);
                let slow = text.contains("kept-slow");
                if refusal.is_none() && !slow {
                    read();
                }
                self.tell_script(
                    json!({ "steer": params["threadId"], "turn": turn, "text": text }),
                );
                if refusal.is_none() && slow {
                    read();
                    self.tell_script(json!("read"));
                }
            }
            "turn/steer" => {
                let text = params["input"][0]["text"].as_str().unwrap_or_default();
                if text.starts_with("change direction\n\nAttached files") {
                    assert_image_attachment(&params["input"]);
                }
                let Some(turn) = self.waiting.as_ref().filter(|turn| {
                    params["threadId"] == turn.thread
                        && params["expectedTurnId"] == turn.id
                        && params["clientUserMessageId"]
                            .as_str()
                            .is_some_and(|id| id.starts_with("msg_"))
                }) else {
                    write(
                        json!({ "id": id, "error": { "code": -32600, "message": "no active turn to steer" } }),
                    );
                    return;
                };
                if text == "too late" {
                    turn.completed("completed", Value::Null);
                    write(
                        json!({ "id": id, "error": { "code": -32600, "message": "no active turn to steer" } }),
                    );
                } else {
                    write(json!({ "id": id, "result": { "turnId": turn.id } }));
                    turn.message("msg-steered", &format!("steered: {text}"));
                    turn.completed("completed", Value::Null);
                }
                self.waiting = None;
            }
            "thread/read" => {
                let thread = params["threadId"].as_str().unwrap_or_default();
                write(match thread {
                    "old" => json!({ "id": id, "error": {
                        "code": -32601, "message": "method not found" } }),
                    _ => json!({ "id": id, "result": { "thread": {
                        "id": thread,
                        "canAcceptDirectInput": !keeps_to_agent(params),
                        "source": { "subAgent": { "thread_spawn": {
                            "agent_path": format!("/root/{thread}") } } },
                    } } }),
                });
            }
            "turn/interrupt" => {
                write(match params["threadId"].as_str() {
                    Some("gone") => json!({ "id": id, "error": {
                        "code": -32600, "message": "no active turn to interrupt" } }),
                    Some("stuck") => json!({ "id": id, "error": {
                        "code": -32603, "message": "internal error" } }),
                    _ => json!({ "id": id, "result": {} }),
                });
                self.tell_script(json!({ "interrupt": params["threadId"] }));
                if let Some(turn) = self.waiting.take()
                    && params["turnId"].as_str() == Some(turn.id.as_str())
                {
                    turn.completed("interrupted", Value::Null);
                }
            }
            _ => write(
                json!({ "id": id, "error": { "code": -32601, "message": "method not found" } }),
            ),
        }
    }
}

pub fn main() {
    let mut server = Server::default();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        match (value.get("method").and_then(Value::as_str), value.get("id")) {
            (Some("initialized"), None) => server.initialized = true,
            (Some(method), Some(id)) => server.on_request(id.clone(), method, &params),
            (None, Some(_)) => server.on_response(&value),
            _ => {}
        }
    }
}
