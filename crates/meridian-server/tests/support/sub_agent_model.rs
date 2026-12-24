//! A scripted model for OpenCode, as an OpenAI-compatible endpoint. The parent
//! launches sub-agents when a message says `LAUNCH name:mode …`, and a
//! sub-agent answers only once the test releases it, so every step of a test
//! waits on something that happened.

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::watch;
use tokio::time::{Duration, timeout};

/// The parent's reply to a sub-agent's report.
pub const WAKE: &str = "wake";

/// One call of the model: by the parent (`parent`), by the parent about a
/// report ([`WAKE`]), or by the sub-agent of that name.
#[derive(Clone)]
pub struct Ask {
    pub who: String,
    pub users: Vec<String>,
}

struct Script {
    asks: watch::Sender<Vec<Ask>>,
    released: watch::Sender<HashSet<String>>,
    calls: AtomicUsize,
}

pub struct Model {
    script: Arc<Script>,
    pub address: std::net::SocketAddr,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Model {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Model {
    pub async fn start() -> Self {
        let script = Arc::new(Script {
            asks: watch::Sender::default(),
            released: watch::Sender::default(),
            calls: AtomicUsize::new(0),
        });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/chat/completions", post(answer))
            .with_state(script.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            script,
            address,
            server,
        }
    }

    /// Lets the calls of `who`, those waiting and those to come, be answered.
    pub fn release(&self, who: &str) {
        self.script.released.send_modify(|released| {
            released.insert(who.to_owned());
        });
    }

    /// Holds the calls of `who` again.
    pub fn hold(&self, who: &str) {
        self.script.released.send_modify(|released| {
            released.remove(who);
        });
    }

    /// Waits for a call by `who` that satisfies `wanted`.
    pub async fn asked(&self, who: &str, wanted: impl Fn(&Ask) -> bool) -> Ask {
        let mut asks = self.script.asks.subscribe();
        let found = |asks: &Vec<Ask>| asks.iter().any(|ask| ask.who == who && wanted(ask));
        let asks = timeout(Duration::from_secs(30), asks.wait_for(found))
            .await
            .unwrap_or_else(|_| panic!("the model was never asked by {who}"))
            .unwrap();
        let ask = asks.iter().find(|ask| ask.who == who && wanted(ask));
        ask.unwrap().clone()
    }
}

fn text_of(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

async fn answer(State(script): State<Arc<Script>>, Json(body): Json<Value>) -> Response {
    if body["tools"].as_array().is_none_or(Vec::is_empty) {
        return say("A title");
    }
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let users = messages
        .iter()
        .filter(|message| message["role"] == "user")
        .map(text_of)
        .collect::<Vec<_>>();
    let ran_a_tool = messages.iter().any(|message| message["role"] == "tool");
    let last = messages.last().cloned().unwrap_or(Value::Null);
    let everything = users.join("\n");
    // The last task given: a sub-agent that is continued is given another.
    let task = everything.rsplit_once("TASK ").map(|(_, task)| {
        let mut words = task.split_whitespace();
        (
            words.next().unwrap_or_default().to_owned(),
            words.next().unwrap_or_default().to_owned(),
        )
    });
    let child = everything.contains("You are a subagent spawned by another session.");
    match task.filter(|_| child) {
        Some((name, mode)) => sub_agent(&script, &name, &mode, users, ran_a_tool, &last).await,
        None => parent(&script, users, &last).await,
    }
}

async fn sub_agent(
    script: &Script,
    name: &str,
    mode: &str,
    users: Vec<String>,
    ran_a_tool: bool,
    last: &Value,
) -> Response {
    record(script, name, users.clone());
    match mode {
        "fail" => {
            let error = json!({"error": {"message": "scripted failure",
                                          "type": "invalid_request_error"}});
            return (StatusCode::BAD_REQUEST, Json(error)).into_response();
        }
        "shell" if !ran_a_tool => return shell(script, name),
        "nest" if !ran_a_tool => {
            let grandchild = format!("{name}-child");
            return call(vec![launch(script, &grandchild, "hold", None)]);
        }
        _ => {}
    }
    released(script, name).await;
    if mode == "later" && last["role"] != "tool" && !ran_a_tool {
        return shell(script, name);
    }
    let heard = users
        .iter()
        .filter(|text| text.contains("STEER"))
        .map(|text| format!(" heard[{}]", text.trim()))
        .collect::<String>();
    say(&format!("DONE {name}{heard}"))
}

async fn parent(script: &Script, users: Vec<String>, last: &Value) -> Response {
    let text = text_of(last);
    if last["role"] == "tool" {
        record(script, "parent", users);
        return say("Launched them.");
    }
    if text.contains("<background-result") {
        record(script, WAKE, users);
        released(script, WAKE).await;
        return say("Noted.");
    }
    record(script, "parent", users);
    if let Some((_, names)) = text.split_once("LAUNCH ") {
        let calls = names
            .split_whitespace()
            .filter_map(|word| word.split_once(':'))
            .map(|(name, mode)| launch(script, name, mode, None))
            .collect();
        return call(calls);
    }
    if let Some((_, rest)) = text.split_once("CONTINUE ") {
        let mut words = rest.split_whitespace();
        let (session, name) = (words.next().unwrap(), words.next().unwrap());
        return call(vec![launch(script, name, "hold", Some(session))]);
    }
    say("OK.")
}

fn record(script: &Script, who: &str, users: Vec<String>) {
    script.asks.send_modify(|asks| {
        asks.push(Ask {
            who: who.to_owned(),
            users,
        });
    });
}

async fn released(script: &Script, who: &str) {
    let mut released = script.released.subscribe();
    // The test ends before the script does.
    let _ = released.wait_for(|released| released.contains(who)).await;
}

fn launch(script: &Script, name: &str, mode: &str, session: Option<&str>) -> Value {
    let mut input = json!({"description": name, "prompt": format!("TASK {name} {mode}"),
                           "agent": "general"});
    if let Some(session) = session {
        input["sessionID"] = json!(session);
    }
    tool_call(script, "subagent", input)
}

fn shell(script: &Script, name: &str) -> Response {
    let input = json!({"command": format!("echo made-by-{name}"), "description": "print"});
    call(vec![tool_call(script, "shell", input)])
}

fn tool_call(script: &Script, name: &str, input: Value) -> Value {
    let id = script.calls.fetch_add(1, Ordering::SeqCst);
    json!({"id": format!("call_{id}"), "type": "function",
           "function": {"name": name, "arguments": input.to_string()}})
}

fn call(mut calls: Vec<Value>) -> Response {
    for (index, call) in calls.iter_mut().enumerate() {
        call["index"] = json!(index);
    }
    stream(
        json!({"role": "assistant", "tool_calls": calls}),
        "tool_calls",
    )
}

fn say(text: &str) -> Response {
    stream(json!({"role": "assistant", "content": text}), "stop")
}

fn stream(delta: Value, finish: &str) -> Response {
    let chunk = |delta: Value, finish: Value| {
        let choice = json!({"index": 0, "delta": delta, "finish_reason": finish});
        let chunk = json!({"id": "c", "object": "chat.completion.chunk", "created": 0,
                           "model": "model", "choices": [choice]});
        format!("data: {chunk}\n\n")
    };
    let body = chunk(delta, Value::Null) + &chunk(json!({}), json!(finish)) + "data: [DONE]\n\n";
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}
