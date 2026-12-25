use serde_json::{Value, json};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, mpsc, oneshot, watch};

pub const GATES_VAR: &str = "TOOL_AGENT_GATES";
pub const SLOW_VAR: &str = "TOOL_AGENT_SLOW";
pub const STEERS_VAR: &str = "TOOL_AGENT_STEERS";

pub fn main() {
    tokio::runtime::Runtime::new().unwrap().block_on(serve());
}

struct Mcp {
    _child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    calls: u64,
}

impl Mcp {
    async fn start(server: &Value) -> Result<Self, String> {
        let mut command = Command::new(server["command"].as_str().ok_or("no command")?);
        let args = server["args"].as_array().cloned().unwrap_or_default();
        command.args(args.iter().filter_map(Value::as_str));
        for pair in server["env"].as_array().into_iter().flatten() {
            let (name, value) = (pair["name"].as_str(), pair["value"].as_str());
            command.env(name.ok_or("no name")?, value.ok_or("no value")?);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| error.to_string())?;
        let input = child.stdin.take().ok_or("no stdin")?;
        let output = BufReader::new(child.stdout.take().ok_or("no stdout")?).lines();
        let mut mcp = Self {
            _child: child,
            input,
            output,
            calls: 0,
        };
        mcp.request("initialize", json!({"protocolVersion": "2025-06-18"}))
            .await?;
        mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await?;
        Ok(mcp)
    }

    async fn send(&mut self, message: Value) -> Result<(), String> {
        let line = format!("{message}\n");
        self.input
            .write_all(line.as_bytes())
            .await
            .map_err(|error| error.to_string())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.calls += 1;
        let id = self.calls;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        let line = self
            .output
            .next_line()
            .await
            .map_err(|error| error.to_string())?
            .ok_or("the tool server closed")?;
        let response: Value = serde_json::from_str(&line).map_err(|error| error.to_string())?;
        assert_eq!(response["id"], id, "an answer to another request");
        match response.get("error") {
            Some(error) => Err(error.to_string()),
            None => Ok(response["result"].clone()),
        }
    }
}

struct Running {
    cancel: watch::Sender<bool>,
    steer: mpsc::UnboundedSender<String>,
}

#[derive(Default)]
struct Session {
    servers: Vec<Value>,
    mcp: Mutex<Option<Mcp>>,
    running: Mutex<Option<Running>>,
}

struct Agent {
    output: Mutex<tokio::io::Stdout>,
    asked: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    helpers: Mutex<HashMap<String, oneshot::Sender<()>>>,
    next: AtomicU64,
}

impl Agent {
    async fn send(&self, message: Value) {
        let mut output = self.output.lock().await;
        let line = format!("{message}\n");
        if output.write_all(line.as_bytes()).await.is_err() || output.flush().await.is_err() {
            std::process::exit(0);
        }
    }

    async fn reply(&self, id: &Value, result: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}))
            .await;
    }

    async fn refuse(&self, id: &Value, code: i64, message: &str) {
        let error = json!({"code": code, "message": message});
        self.send(json!({"jsonrpc": "2.0", "id": id, "error": error}))
            .await;
    }

    async fn say(&self, text: String) {
        self.update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": text},
        }))
        .await;
    }

    async fn run_helper(&self, name: &str) {
        let (cancel, cancelled) = oneshot::channel();
        self.helpers.lock().await.insert(name.to_owned(), cancel);
        for update in [
            json!({"sessionUpdate": "tool_call", "toolCallId": "launch",
                   "title": name, "status": "completed"}),
            json!({"sessionUpdate": "subagent_update", "sessionId": name,
                   "capabilities": {"cancel": {}}, "state": {"state": "running"}}),
            json!({"sessionUpdate": "session_message", "messageId": "launch",
                   "senderSessionId": "s1", "recipientSessionId": name}),
        ] {
            self.update(update).await;
        }
        cancelled.await.unwrap();
        let idle = json!({"state": "idle", "stopReason": "cancelled"});
        self.update(json!({"sessionUpdate": "subagent_update", "sessionId": name, "state": idle}))
            .await;
    }

    async fn update(&self, update: Value) {
        let params = json!({"sessionId": "s1", "update": update});
        self.send(json!({"jsonrpc": "2.0", "method": "session/update", "params": params}))
            .await;
    }

    async fn ask(&self, title: &str) -> Value {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (answered, answer) = oneshot::channel();
        self.asked.lock().await.insert(id, answered);
        let params = json!({
            "sessionId": "s1",
            "toolCall": {"toolCallId": format!("ask-{id}"), "title": title, "kind": "execute"},
            "options": [
                {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                {"optionId": "no", "name": "Reject", "kind": "reject_once"},
            ],
        });
        self.send(json!({"jsonrpc": "2.0", "id": id,
                         "method": "session/request_permission", "params": params}))
            .await;
        answer.await.unwrap_or_default()
    }
}

fn prompt_text(params: &Value) -> String {
    let blocks = params["prompt"].as_array().cloned().unwrap_or_default();
    let texts = blocks.iter().filter_map(|block| block["text"].as_str());
    texts.collect::<Vec<_>>().join("\n")
}

fn steps(text: &str) -> Vec<Value> {
    let Some(script) = text.strip_prefix("do:") else {
        return vec![json!({"say": format!("got: {text}")})];
    };
    let mut values = serde_json::Deserializer::from_str(script).into_iter::<Vec<Value>>();
    values.next().unwrap().unwrap()
}

async fn gate(name: &str) {
    let address = std::env::var(GATES_VAR).unwrap();
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(format!("{name}\n").as_bytes())
        .await
        .unwrap();
    let mut lines = BufReader::new(stream).lines();
    lines.next_line().await.unwrap();
}

fn call_later(session: Arc<Session>, call: Value) {
    tokio::spawn(async move {
        gate("later").await;
        let mut mcp = session.mcp.lock().await;
        let result = mcp.as_mut().unwrap().request("tools/call", call).await;
        let refused = result.is_ok_and(|result| result["isError"] == true);
        gate(if refused { "refused" } else { "allowed" }).await;
    });
}

async fn step(
    agent: &Agent,
    session: &Arc<Session>,
    prompt: &str,
    step: &Value,
    steered: &mut mpsc::UnboundedReceiver<String>,
) -> Result<(), String> {
    if let Some(text) = step["say"].as_str() {
        agent.say(text.to_owned()).await;
    } else if let Some(name) = step["gate"].as_str() {
        gate(name).await;
    } else if let Some(name) = step["helper"].as_str() {
        agent.run_helper(name).await;
    } else if let Some(name) = step["tool"].as_str() {
        let mut mcp = session.mcp.lock().await;
        if mcp.is_none() {
            let server = session.servers.first().ok_or("no tool server")?;
            *mcp = Some(Mcp::start(server).await?);
        }
        let params = json!({"name": name, "arguments": step["args"]});
        let result = mcp.as_mut().unwrap().request("tools/call", params).await?;
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        let failed = if result["isError"] == true {
            " failed"
        } else {
            ""
        };
        agent.say(format!("{name}{failed}: {text}\n")).await;
    } else if step["tools"] == true {
        let mut mcp = session.mcp.lock().await;
        if mcp.is_none() {
            let server = session.servers.first().ok_or("no tool server")?;
            *mcp = Some(Mcp::start(server).await?);
        }
        let listed = mcp
            .as_mut()
            .unwrap()
            .request("tools/list", json!({}))
            .await?;
        agent.say(listed.to_string()).await;
    } else if step["servers"] == true {
        agent
            .say(format!("servers: {}", session.servers.len()))
            .await;
    } else if step["server"] == true {
        agent.say(json!(session.servers).to_string()).await;
    } else if step["prompt"] == true {
        agent.say(format!("prompt: {prompt}")).await;
    } else if step["later"].is_object() {
        call_later(session.clone(), step["later"].clone());
    } else if let Some(title) = step["ask"].as_str() {
        let answer = agent.ask(title).await;
        let chosen = answer["outcome"]["optionId"]
            .as_str()
            .or_else(|| answer["outcome"]["outcome"].as_str())
            .unwrap_or("nothing")
            .to_owned();
        agent.say(format!("{title}: {chosen}")).await;
    } else if step["steered"] == true {
        let text = steered.recv().await.ok_or("steering closed")?;
        agent.say(format!("steered: {text}")).await;
    } else if let Some(reason) = step["fail"].as_str() {
        return Err(reason.to_owned());
    } else if step["crash"] == true {
        std::process::exit(3);
    }
    Ok(())
}

async fn run_prompt(agent: Arc<Agent>, session: Arc<Session>, id: Value, text: String) {
    let (cancel, mut cancelled) = watch::channel(false);
    let (steer, mut steered) = mpsc::unbounded_channel();
    *session.running.lock().await = Some(Running { cancel, steer });
    let work = async {
        for next in steps(&text) {
            step(&agent, &session, &text, &next, &mut steered).await?;
        }
        Ok::<_, String>(())
    };
    let ended = tokio::select! {
        ended = work => Some(ended),
        _ = cancelled.wait_for(|cancelled| *cancelled) => None,
    };
    if ended.is_none() {
        *session.mcp.lock().await = None;
    }
    *session.running.lock().await = None;
    match ended {
        Some(Ok(())) => agent.reply(&id, json!({"stopReason": "end_turn"})).await,
        Some(Err(reason)) => agent.refuse(&id, -32000, &reason).await,
        None => agent.reply(&id, json!({"stopReason": "cancelled"})).await,
    }
}

async fn serve() {
    let agent = Arc::new(Agent {
        output: Mutex::new(tokio::io::stdout()),
        asked: Mutex::default(),
        helpers: Mutex::default(),
        next: AtomicU64::new(1000),
    });
    let steers = std::env::var_os(STEERS_VAR).is_some();
    let mut session = Arc::new(Session::default());
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let message: Value = serde_json::from_str(&line).unwrap();
        let (id, params) = (&message["id"], &message["params"]);
        let Some(method) = message["method"].as_str() else {
            if let Some(answered) = id.as_u64()
                && let Some(answered) = agent.asked.lock().await.remove(&answered)
            {
                let _ = answered.send(message["result"].clone());
            }
            continue;
        };
        match method {
            "initialize" => {
                let mut result = json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {"loadSession": false},
                    "agentInfo": {"name": "tool-agent", "version": "1"},
                });
                if steers {
                    result["_meta"] = json!({"steering": {"supported": true}});
                }
                agent.reply(id, result).await;
            }
            "session/new" => {
                if std::env::var_os(SLOW_VAR).is_some() {
                    gate("starting").await;
                }
                session = Arc::new(Session {
                    servers: params["mcpServers"].as_array().cloned().unwrap_or_default(),
                    ..Session::default()
                });
                agent.reply(id, json!({"sessionId": "s1"})).await;
            }
            "session/prompt" => {
                let text = prompt_text(params);
                let run = run_prompt(agent.clone(), session.clone(), id.clone(), text);
                tokio::spawn(run);
            }
            "session/cancel" => {
                let session_id = params["sessionId"].as_str().unwrap();
                if let Some(cancel) = agent.helpers.lock().await.remove(session_id) {
                    cancel.send(()).unwrap();
                } else if let Some(running) = session.running.lock().await.as_ref() {
                    running.cancel.send_replace(true);
                }
            }
            "_session/steering" if steers => {
                let outcome = match session.running.lock().await.as_ref() {
                    Some(running) if running.steer.send(prompt_text(params)).is_ok() => "injected",
                    _ => "promptRequired",
                };
                agent.reply(id, json!({"outcome": outcome})).await;
            }
            _ if !id.is_null() => agent.refuse(id, -32601, "method not found").await,
            _ => {}
        }
    }
}
