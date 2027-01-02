use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

type Script = Arc<dyn Fn(&Value) -> Option<Value> + Send + Sync>;

pub struct Model {
    pub port: u16,
    pub requests: Arc<Mutex<Vec<Value>>>,
}

impl Model {
    pub fn start(script: impl Fn(&Value) -> Option<Value> + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("address").port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let script: Script = Arc::new(script);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (script, seen) = (script.clone(), seen.clone());
                std::thread::spawn(move || serve(stream, &script, &seen));
            }
        });
        Self { port, requests }
    }

    pub fn heard(&self, needle: &str) -> bool {
        let requests = self.requests.lock().expect("requests");
        requests
            .iter()
            .any(|request| request.to_string().contains(needle))
    }
}

fn serve(mut stream: TcpStream, script: &Script, seen: &Mutex<Vec<Value>>) {
    let Ok(reading) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reading);
    let mut line = String::new();
    let mut length = 0;
    let mut posts = false;
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        let lower = line.to_ascii_lowercase();
        posts |= lower.starts_with("post ");
        if let Some(value) = lower.strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let response = if posts {
        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
        seen.lock().expect("requests").push(body.clone());
        events(script(&body).unwrap_or_else(|| json!({ "content": "done" })))
    } else {
        "content-type: application/json\r\nconnection: close\r\n\r\n{\"data\":[]}".to_owned()
    };
    stream
        .write_all(format!("HTTP/1.1 200 OK\r\n{response}").as_bytes())
        .ok();
}

fn events(mut delta: Value) -> String {
    let finish = match delta.get("tool_calls") {
        Some(_) => "tool_calls",
        None => "stop",
    };
    delta["role"] = json!("assistant");
    let chunk = |delta: Value, finish: Value| {
        json!({ "id": "c", "object": "chat.completion.chunk", "created": 1, "model": "probe-model",
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
            "usage": { "prompt_tokens": 1000, "completion_tokens": 24, "total_tokens": 1024 } })
    };
    format!(
        "content-type: text/event-stream\r\nconnection: close\r\n\r\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        chunk(delta, Value::Null),
        chunk(json!({}), json!(finish)),
    )
}

pub fn call(name: &str, arguments: Value) -> Value {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    json!({ "tool_calls": [{ "index": 0, "id": format!("call_{id}"), "type": "function",
        "function": { "name": name, "arguments": arguments.to_string() } }] })
}

pub fn main_turn(request: &Value) -> bool {
    request["tools"].as_array().is_some_and(|tools| {
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "run_terminal_command")
    })
}

pub fn results(request: &Value) -> usize {
    let messages = request["messages"].as_array();
    messages.map_or(0, |messages| {
        let last_user = messages
            .iter()
            .rposition(|message| message["role"] == "user");
        messages
            .iter()
            .skip(last_user.unwrap_or(0))
            .filter(|message| message["role"] == "tool")
            .count()
    })
}

pub fn child(request: &Value) -> bool {
    let text = request["messages"].to_string();
    text.contains("CHILDTASK") && !text.contains("PARENTTASK")
}
