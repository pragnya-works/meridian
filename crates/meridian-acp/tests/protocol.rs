use meridian_acp::{AcpClient, AcpClientEvent};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};
use tokio::time::{Duration, timeout};

fn acp_pair() -> (AcpClient, tokio::io::DuplexStream, tokio::io::DuplexStream) {
    let (client_writer, agent_reader) = duplex(64 * 1024);
    let (agent_writer, client_reader) = duplex(64 * 1024);
    (
        AcpClient::new(client_reader, client_writer),
        agent_reader,
        agent_writer,
    )
}

async fn write_json(writer: &mut tokio::io::DuplexStream, value: Value) {
    let mut bytes = serde_json::to_vec(&value).unwrap();
    bytes.push(b'\n');
    writer.write_all(&bytes).await.unwrap();
    writer.flush().await.unwrap();
}

#[tokio::test]
async fn acp_prompt_round_trip_streams_updates_and_answers_permission_request() {
    let (client, agent_reader, mut agent_writer) = acp_pair();
    let agent = tokio::spawn(async move {
        let mut lines = BufReader::new(agent_reader).lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            let value: Value = serde_json::from_str(&line).unwrap();
            if value.get("method").is_none() {
                if value.get("id") == Some(&json!(900)) {
                    assert_eq!(value["result"]["outcome"]["outcome"], "selected");
                    write_json(
                        &mut agent_writer,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{
                            "sessionId":"session-1",
                            "update":{"sessionUpdate":"agent_message_chunk","messageId":"agent-message-1","content":{"type":"text","text":"hello"}}
                        }}),
                    )
                    .await;
                    write_json(
                        &mut agent_writer,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{
                            "sessionId":"session-1",
                            "update":{"sessionUpdate":"state_update","state":"idle","stopReason":"end_turn"}
                        }}),
                    )
                    .await;
                }
                continue;
            }

            let method = value["method"].as_str().unwrap();
            let id = value.get("id").cloned();
            match method {
                "initialize" => {
                    assert_eq!(value["params"]["protocolVersion"], 2);
                    write_json(
                        &mut agent_writer,
                        json!({"jsonrpc":"2.0","id":id.unwrap(),"result":{
                            "protocolVersion":2,
                            "info":{"name":"mock-agent","version":"1.0.0"},
                            "capabilities":{"sessions":{}}
                        }}),
                    )
                    .await;
                }
                "session/new" => {
                    write_json(
                        &mut agent_writer,
                        json!({"jsonrpc":"2.0","id":id.unwrap(),"result":{"sessionId":"session-1"}}),
                    )
                    .await;
                }
                "session/prompt" => {
                    assert_eq!(value["params"]["prompt"][0]["text"], "say hello");
                    write_json(
                        &mut agent_writer,
                        json!({"jsonrpc":"2.0","id":id.unwrap(),"result":{"accepted":true}}),
                    )
                    .await;
                    write_json(
                        &mut agent_writer,
                        json!({"jsonrpc":"2.0","method":"session/update","params":{
                            "sessionId":"session-1",
                            "update":{"sessionUpdate":"state_update","state":"running"}
                        }}),
                    )
                    .await;
                    write_json(
                        &mut agent_writer,
                        json!({"jsonrpc":"2.0","id":900,"method":"session/request_permission","params":{
                            "sessionId":"session-1",
                            "subject":{"type":"command","command":"echo hello","cwd":"/tmp"},
                            "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}]
                        }}),
                    )
                    .await;
                }
                _ => panic!("unexpected agent method {method}"),
            }
        }
    });

    let mut events = client.subscribe();
    client.initialize("meridian-test", "0.1.0").await.unwrap();
    let session_id = client.session_new("/tmp", json!([])).await.unwrap();
    assert_eq!(session_id, "session-1");
    client.prompt_text(&session_id, "say hello").await.unwrap();

    let permission = timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await.unwrap() {
                AcpClientEvent::Request { id, method, .. }
                    if method == "session/request_permission" =>
                {
                    return id;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    client
        .respond(
            permission,
            json!({"outcome":{"outcome":"selected","optionId":"allow"}}),
        )
        .await
        .unwrap();

    let mut saw_chunk = false;
    timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await.unwrap() {
                AcpClientEvent::Notification { method, params } if method == "session/update" => {
                    let update = &params["update"];
                    if update["sessionUpdate"] == "agent_message_chunk" {
                        saw_chunk = true;
                    }
                    if update["sessionUpdate"] == "state_update" && update["state"] == "idle" {
                        return;
                    }
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(saw_chunk);
    agent.abort();
}

#[tokio::test]
async fn final_response_without_trailing_newline_still_completes_request() {
    let (client, mut agent_reader, mut agent_writer) = acp_pair();
    tokio::spawn(async move {
        let mut lines = BufReader::new(&mut agent_reader).lines();
        let line = lines.next_line().await.unwrap().unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        let bytes =
            serde_json::to_vec(&json!({"jsonrpc":"2.0","id":request["id"],"result":{"ok":true}}))
                .unwrap();
        agent_writer.write_all(&bytes).await.unwrap();
        agent_writer.flush().await.unwrap();
        drop(agent_writer);
    });

    let result = client.request("x/test", json!({})).await.unwrap();
    assert_eq!(result, json!({"ok":true}));
}
