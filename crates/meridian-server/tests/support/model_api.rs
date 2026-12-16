//! Streams replies the way OpenAI and Anthropic endpoints do.

use super::{MODEL, ModelProtocol};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

pub fn tool_response(protocol: ModelProtocol, id: &str, name: &str, args: Value) -> Response {
    match protocol {
        ModelProtocol::OpenAi => openai([
            (
                json!({"role":"assistant","tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}]}),
                Value::Null,
            ),
            (json!({}), json!("tool_calls")),
        ]),
        ModelProtocol::Anthropic => anthropic(
            json!({"type":"tool_use","id":id,"name":name,"input":{}}),
            json!({"type":"input_json_delta","partial_json":args.to_string()}),
            "tool_use",
        ),
    }
}

pub fn text_response(protocol: ModelProtocol, text: &str) -> Response {
    match protocol {
        ModelProtocol::OpenAi => openai([
            (json!({"role":"assistant","content":text}), Value::Null),
            (json!({}), json!("stop")),
        ]),
        ModelProtocol::Anthropic => anthropic(
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":text}),
            "end_turn",
        ),
    }
}

fn openai(chunks: [(Value, Value); 2]) -> Response {
    let mut data = String::new();
    for (delta, finish) in chunks {
        data += &format!(
            "data: {}\n\n",
            json!({
                "id": "chatcmpl-meridian",
                "object": "chat.completion.chunk",
                "created": 1700000000,
                "model": MODEL,
                "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]
            })
        );
    }
    data += "data: [DONE]\n\n";
    ([(header::CONTENT_TYPE, "text/event-stream")], data).into_response()
}

fn anthropic(block: Value, delta: Value, stop: &str) -> Response {
    let frames = [
        json!({"type":"message_start","message":{"id":"msg_meridian","type":"message","role":"assistant","content":[],"model":MODEL,"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":32,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":block}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":stop,"stop_sequence":null},"usage":{"output_tokens":15}}),
        json!({"type":"message_stop"}),
    ];
    let data = frames
        .iter()
        .map(|frame| {
            format!(
                "event: {}\ndata: {frame}\n\n",
                frame["type"].as_str().unwrap()
            )
        })
        .collect::<String>();
    ([(header::CONTENT_TYPE, "text/event-stream")], data).into_response()
}
