use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::watch;
use tokio::time::{Duration, timeout};

pub const ANSWER: &str = "the scout found it";

#[derive(Clone, Debug)]
pub struct Ask {
    pub users: String,
    pub results: String,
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

struct Turn {
    users: String,
    called: String,
    results: String,
}

struct Order {
    server: String,
    tool: String,
    arguments: Value,
}

fn order(users: &str) -> Option<Order> {
    let after = |keyword: &str| {
        let mut words = users.rsplit_once(keyword)?.1.split_whitespace();
        Some((words.next()?.to_owned(), words.next()?.to_owned()))
    };
    let delegates = users.rfind("DELEGATE ") > users.rfind("USE ");
    if let Some((title, mode)) = after("DELEGATE ").filter(|_| delegates) {
        return Some(Order {
            server: "meridian-agents".to_owned(),
            tool: "delegate_task".to_owned(),
            arguments: json!({"title": title, "task": format!("CHILD {mode}")}),
        });
    }
    let (server, tool) = after("USE ")?;
    Some(Order {
        server,
        tool,
        arguments: json!({"title": "Notes", "workspaceRoot": std::env::temp_dir()}),
    })
}

fn decide(script: &Script, turn: Turn, tools: &Value) -> Reply {
    let Turn {
        users,
        called,
        results,
    } = turn;
    script.asks.send_modify(|asks| {
        asks.push(Ask {
            users: users.clone(),
            results,
        });
    });
    let latest = |marker: &str| users.rfind(marker);
    let ordered = latest("DELEGATE ").max(latest("USE "));
    if latest("Another agent gave you this task") > ordered {
        return if users.contains("CHILD hold") {
            Reply::Never
        } else {
            Reply::Say(ANSWER.to_owned())
        };
    }
    if latest("sub-agents of yours have finished") > ordered {
        return Reply::Say("I have read the report.".to_owned());
    }
    let Some(Order {
        server,
        tool,
        arguments,
    }) = order(&users)
    else {
        return Reply::Say("A title".to_owned());
    };
    if called.contains(&tool) {
        return Reply::Say("Started.".to_owned());
    }
    if let Some((name, namespace)) = find(tools, &tool, None) {
        Reply::Call {
            name,
            namespace,
            arguments,
        }
    } else if let Some((name, namespace)) = find(tools, "execute", None) {
        let code = format!("return await tools[\"{server}\"].{tool}({arguments})");
        Reply::Call {
            name,
            namespace,
            arguments: json!({ "code": code }),
        }
    } else if let Some((name, namespace)) = find(tools, "ToolSearch", None) {
        Reply::Call {
            name,
            namespace,
            arguments: json!({"query": format!("select:mcp__{server}__{tool}")}),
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
    let kind = |kind: &'static str, field: &'static str| {
        input
            .iter()
            .filter(move |item| item["type"] == kind)
            .map(move |item| item[field].to_string())
            .collect::<String>()
    };
    let turn = Turn {
        users,
        called: kind("function_call", "name"),
        results: kind("function_call_output", "output"),
    };
    let id = script.calls.fetch_add(1, Ordering::SeqCst);
    let item = match decide(&script, turn, &body["tools"]) {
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
    let turn = Turn {
        users,
        called: messages
            .iter()
            .filter_map(|message| message["tool_calls"].as_array())
            .flatten()
            .map(|call| call["function"].to_string())
            .collect(),
        results: messages
            .iter()
            .filter(|message| message["role"] == "tool")
            .map(|message| message["content"].to_string())
            .collect(),
    };
    let id = script.calls.fetch_add(1, Ordering::SeqCst);
    let (delta, finish) = match decide(&script, turn, &body["tools"]) {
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
    let kind = |kind: &'static str, field: &'static str| {
        messages
            .iter()
            .filter_map(|message| message["content"].as_array())
            .flatten()
            .filter(move |block| block["type"] == kind)
            .map(move |block| block[field].to_string())
            .collect::<String>()
    };
    let turn = Turn {
        users,
        called: kind("tool_use", "name"),
        results: kind("tool_result", "content"),
    };
    let id = script.calls.fetch_add(1, Ordering::SeqCst);
    let (block, delta, stop) = match decide(&script, turn, &body["tools"]) {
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
