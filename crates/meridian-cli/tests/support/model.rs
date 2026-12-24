//! A scripted model for real agents, speaking the OpenAI Responses API that
//! Codex uses, the chat completions that OpenCode uses and the Messages API
//! that Claude Code uses. The thread's
//! agent delegates when told `DELEGATE <title> <mode>`, and the sub-agent it
//! starts answers, or with the mode `hold` never does.

use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::watch;
use tokio::time::{Duration, timeout};

/// What a sub-agent answers.
pub const ANSWER: &str = "the scout found it";

/// One call of the model: the text of its user messages.
#[derive(Clone, Debug)]
pub struct Ask {
    pub users: String,
}

#[derive(Default)]
struct Script {
    asks: watch::Sender<Vec<Ask>>,
    calls: AtomicUsize,
}

pub struct Model {
    script: Arc<Script>,
    pub address: std::net::SocketAddr,
}

enum Reply {
    Say(String),
    /// A call of the tool named, in the namespace if it has one.
    Call {
        name: String,
        namespace: Option<String>,
        arguments: Value,
    },
    Never,
}

impl Model {
    pub async fn start() -> Self {
        let script = Arc::new(Script::default());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1/responses", post(responses))
            .route("/v1/chat/completions", post(completions))
            .route("/v1/messages", post(messages))
            .with_state(script.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { script, address }
    }

    /// Waits for a call that satisfies `wanted`.
    pub async fn asked(&self, wanted: impl Fn(&Ask) -> bool) -> Ask {
        let mut asks = self.script.asks.subscribe();
        let found = asks.wait_for(|asks| asks.iter().any(&wanted));
        let Ok(asks) = timeout(Duration::from_secs(60), found).await else {
            panic!("never asked: {:#?}", *self.script.asks.borrow());
        };
        let asks = asks.unwrap();
        asks.iter().find(|ask| wanted(ask)).unwrap().clone()
    }
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

/// The tool whose name ends the path to `wanted`, however the agent nests it.
fn find(tools: &Value, wanted: &str, namespace: Option<&str>) -> Option<(String, Option<String>)> {
    for tool in tools.as_array().into_iter().flatten() {
        let tool = tool.get("function").unwrap_or(tool);
        let name = tool["name"].as_str().unwrap_or_default();
        if name.ends_with(wanted) {
            return Some((name.to_owned(), namespace.map(str::to_owned)));
        }
        if let Some(found) = find(&tool["tools"], wanted, Some(name)) {
            return Some(found);
        }
    }
    None
}

fn calls_delegate(call: &str) -> bool {
    call.contains("delegate_task")
}

/// `delegated` is whether the history already holds a call of the tool.
fn decide(script: &Script, users: String, tools: &Value, delegated: bool) -> Reply {
    script.asks.send_modify(|asks| {
        asks.push(Ask {
            users: users.clone(),
        });
    });
    let delegate = find(tools, "delegate_task", None);
    if users.contains("Another agent gave you this task") {
        return if users.contains("CHILD hold") {
            Reply::Never
        } else {
            Reply::Say(ANSWER.to_owned())
        };
    }
    if users.contains("sub-agents of yours have finished") {
        return Reply::Say("I have read the report.".to_owned());
    }
    let order = users.rsplit_once("DELEGATE ").map(|(_, order)| {
        let mut words = order.split_whitespace();
        (
            words.next().unwrap_or_default().to_owned(),
            words.next().unwrap_or_default().to_owned(),
        )
    });
    let Some((title, mode)) = order else {
        return Reply::Say("A title".to_owned());
    };
    if delegated {
        return Reply::Say("Started.".to_owned());
    }
    let arguments = json!({"title": title, "task": format!("CHILD {mode}")});
    // OpenCode reaches the tools of MCP servers from code it runs.
    if let Some((name, namespace)) = delegate {
        Reply::Call {
            name,
            namespace,
            arguments,
        }
    } else if let Some((name, namespace)) = find(tools, "execute", None) {
        let code = format!("return await tools[\"meridian-agents\"].delegate_task({arguments})");
        Reply::Call {
            name,
            namespace,
            arguments: json!({ "code": code }),
        }
    } else if let Some((name, namespace)) = find(tools, "ToolSearch", None) {
        // Claude Code loads the tools of MCP servers when they are asked for.
        Reply::Call {
            name,
            namespace,
            arguments: json!({"query": "select:mcp__meridian-agents__delegate_task"}),
        }
    } else {
        Reply::Say("I have no tool for that.".to_owned())
    }
}

fn events(body: String) -> Response {
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

async fn responses(State(script): State<Arc<Script>>, Json(body): Json<Value>) -> Response {
    let input = body["input"].as_array().cloned().unwrap_or_default();
    let users = input
        .iter()
        .filter(|item| item["role"] == "user")
        .map(|item| text_of(&item["content"]))
        .collect::<Vec<_>>()
        .join("\n");
    let delegated = input
        .iter()
        .any(|item| item["type"] == "function_call" && calls_delegate(&item["name"].to_string()));
    let id = script.calls.fetch_add(1, Ordering::SeqCst);
    let item = match decide(&script, users, &body["tools"], delegated) {
        Reply::Never => return std::future::pending().await,
        Reply::Say(text) => json!({"type": "message", "role": "assistant", "id": format!("m{id}"),
                                   "content": [{"type": "output_text", "text": text}]}),
        Reply::Call {
            name,
            namespace,
            arguments,
        } => {
            let mut call = json!({"type": "function_call", "id": format!("fc{id}"),
                                  "call_id": format!("call{id}"), "name": name,
                                  "arguments": arguments.to_string()});
            if let Some(namespace) = namespace {
                call["namespace"] = json!(namespace);
            }
            call
        }
    };
    let event = |kind: &str, mut data: Value| {
        data["type"] = json!(kind);
        format!("event: {kind}\ndata: {data}\n\n")
    };
    let usage = json!({"input_tokens": 1, "input_tokens_details": null, "output_tokens": 1,
                       "output_tokens_details": null, "total_tokens": 2});
    events(
        event(
            "response.created",
            json!({"response": {"id": format!("r{id}")}}),
        ) + &event("response.output_item.done", json!({"item": item}))
            + &event(
                "response.completed",
                json!({"response": {"id": format!("r{id}"), "usage": usage}}),
            ),
    )
}

async fn completions(State(script): State<Arc<Script>>, Json(body): Json<Value>) -> Response {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let users = messages
        .iter()
        .filter(|message| message["role"] == "user")
        .map(|message| text_of(&message["content"]))
        .collect::<Vec<_>>()
        .join("\n");
    // The tool is named in the code that calls it.
    let delegated = messages.iter().any(|message| {
        let mut calls = message["tool_calls"].as_array().into_iter().flatten();
        calls.any(|call| calls_delegate(&call["function"].to_string()))
    });
    let id = script.calls.fetch_add(1, Ordering::SeqCst);
    let (delta, finish) = match decide(&script, users, &body["tools"], delegated) {
        Reply::Never => return std::future::pending().await,
        Reply::Say(text) => (json!({"role": "assistant", "content": text}), "stop"),
        Reply::Call {
            name, arguments, ..
        } => (
            json!({"role": "assistant", "tool_calls": [{
                "index": 0, "id": format!("call_{id}"), "type": "function",
                "function": {"name": name, "arguments": arguments.to_string()}}]}),
            "tool_calls",
        ),
    };
    let chunk = |delta: Value, finish: Value| {
        let choice = json!({"index": 0, "delta": delta, "finish_reason": finish});
        let chunk = json!({"id": "c", "object": "chat.completion.chunk", "created": 0,
                           "model": "model", "choices": [choice]});
        format!("data: {chunk}\n\n")
    };
    events(chunk(delta, Value::Null) + &chunk(json!({}), json!(finish)) + "data: [DONE]\n\n")
}

async fn messages(State(script): State<Arc<Script>>, Json(body): Json<Value>) -> Response {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let users = messages
        .iter()
        .filter(|message| message["role"] == "user")
        .map(|message| text_of(&message["content"]))
        .collect::<Vec<_>>()
        .join("\n");
    let delegated = messages.iter().any(|message| {
        let mut blocks = message["content"].as_array().into_iter().flatten();
        blocks
            .any(|block| block["type"] == "tool_use" && calls_delegate(&block["name"].to_string()))
    });
    let id = script.calls.fetch_add(1, Ordering::SeqCst);
    let (block, delta, stop) = match decide(&script, users, &body["tools"], delegated) {
        Reply::Never => return std::future::pending().await,
        Reply::Say(text) => (
            json!({"type": "text", "text": ""}),
            json!({"type": "text_delta", "text": text}),
            "end_turn",
        ),
        Reply::Call {
            name, arguments, ..
        } => (
            json!({"type": "tool_use", "id": format!("toolu_{id}"), "name": name, "input": {}}),
            json!({"type": "input_json_delta", "partial_json": arguments.to_string()}),
            "tool_use",
        ),
    };
    let event = |kind: &str, mut data: Value| {
        data["type"] = json!(kind);
        format!("event: {kind}\ndata: {data}\n\n")
    };
    let usage = json!({"input_tokens": 1, "output_tokens": 1});
    let message = json!({"id": format!("msg_{id}"), "type": "message", "role": "assistant",
                         "model": body["model"], "content": [], "stop_reason": null,
                         "usage": usage});
    events(
        event("message_start", json!({"message": message}))
            + &event(
                "content_block_start",
                json!({"index": 0, "content_block": block}),
            )
            + &event("content_block_delta", json!({"index": 0, "delta": delta}))
            + &event("content_block_stop", json!({"index": 0}))
            + &event(
                "message_delta",
                json!({"delta": {"stop_reason": stop}, "usage": {"output_tokens": 1}}),
            )
            + &event("message_stop", json!({})),
    )
}
