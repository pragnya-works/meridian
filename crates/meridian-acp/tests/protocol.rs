use meridian_acp::{AcpClient, AcpClientEvent, AcpEvents, ClientCapabilities, FsCapabilities};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};
use tokio::time::{Duration, timeout};

fn acp_pair() -> (
    AcpClient,
    AcpEvents,
    tokio::io::DuplexStream,
    tokio::io::DuplexStream,
) {
    let (client_writer, agent_reader) = duplex(64 * 1024);
    let (agent_writer, client_reader) = duplex(64 * 1024);
    let (client, events) = AcpClient::new(client_reader, client_writer);
    (client, events, agent_reader, agent_writer)
}

async fn write_json(writer: &mut tokio::io::DuplexStream, value: Value) {
    let mut bytes = serde_json::to_vec(&value).unwrap();
    bytes.push(b'\n');
    writer.write_all(&bytes).await.unwrap();
    writer.flush().await.unwrap();
}

fn capabilities() -> ClientCapabilities {
    ClientCapabilities {
        fs: FsCapabilities {
            read_text_file: true,
            write_text_file: true,
        },
        terminal: false,
        subagents: None,
        meta: None,
        elicitation: None,
    }
}

#[tokio::test]
async fn v1_prompt_streams_updates_and_permission_while_prompt_is_pending() {
    let (client, mut events, agent_reader, mut agent_writer) = acp_pair();
    let agent = tokio::spawn(async move {
        let mut lines = BufReader::new(agent_reader).lines();
        let mut prompt_id = Value::Null;
        while let Some(line) = lines.next_line().await.unwrap() {
            let value: Value = serde_json::from_str(&line).unwrap();
            if value.get("method").is_none() {
                assert_eq!(value["id"], json!(900));
                assert_eq!(value["result"]["outcome"]["optionId"], "allow");
                write_json(
                    &mut agent_writer,
                    json!({"jsonrpc":"2.0","method":"session/update","params":{
                        "sessionId":"session-1",
                        "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}
                    }}),
                )
                .await;
                write_json(
                    &mut agent_writer,
                    json!({"jsonrpc":"2.0","id":prompt_id,"result":{"stopReason":"end_turn"}}),
                )
                .await;
                continue;
            }
            let id = value.get("id").cloned().unwrap();
            match value["method"].as_str().unwrap() {
                "initialize" => {
                    assert_eq!(value["params"]["protocolVersion"], 1);
                    assert_eq!(
                        value["params"]["clientCapabilities"]["fs"]["readTextFile"],
                        true
                    );
                    assert_eq!(value["params"]["clientInfo"]["name"], "meridian-test");
                    write_json(
                        &mut agent_writer,
                        json!({"jsonrpc":"2.0","id":id,"result":{
                            "protocolVersion":1,
                            "agentCapabilities":{"loadSession":true},
                            "authMethods":[]
                        }}),
                    )
                    .await;
                }
                "session/new" => {
                    write_json(
                        &mut agent_writer,
                        json!({"jsonrpc":"2.0","id":id,"result":{
                            "sessionId":"session-1",
                            "models":{"currentModelId":"fast","availableModels":[{"modelId":"fast","name":"Fast"}]}
                        }}),
                    )
                    .await;
                }
                "session/prompt" => {
                    assert_eq!(value["params"]["prompt"][0]["text"], "say hello");
                    prompt_id = id;
                    write_json(
                        &mut agent_writer,
                        json!({"jsonrpc":"2.0","id":900,"method":"session/request_permission","params":{
                            "sessionId":"session-1",
                            "toolCall":{"toolCallId":"call-1","title":"echo hello","kind":"execute"},
                            "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}]
                        }}),
                    )
                    .await;
                }
                other => panic!("unexpected agent method {other}"),
            }
        }
    });

    let init = client
        .initialize("meridian-test", "0.1.0", &capabilities())
        .await
        .unwrap();
    assert_eq!(init["agentCapabilities"]["loadSession"], true);
    let session = client
        .session_new("/tmp", json!([]), Value::Null)
        .await
        .unwrap();
    assert_eq!(session.session_id, "session-1");
    assert_eq!(session.result["models"]["currentModelId"], "fast");

    let prompt_client = client.clone();
    let prompt = tokio::spawn(async move {
        prompt_client
            .prompt_text("session-1", "say hello")
            .await
            .unwrap()
    });

    let permission = timeout(Duration::from_secs(5), async {
        loop {
            if let AcpClientEvent::Request { id, method, .. } = events.recv().await.unwrap()
                && method == "session/request_permission"
            {
                return id;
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

    let result = timeout(Duration::from_secs(5), prompt)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result["stopReason"], "end_turn");

    let mut saw_chunk = false;
    while let Ok(event) = events.try_recv() {
        if let AcpClientEvent::Notification { params, .. } = event {
            saw_chunk |= params["update"]["sessionUpdate"] == "agent_message_chunk";
        }
    }
    assert!(
        saw_chunk,
        "update sent before the prompt response must already be queued"
    );
    agent.abort();
}

#[tokio::test]
async fn ordered_prompt_cannot_finish_before_the_event_consumer_takes_the_last_update() {
    use std::future::{Future, poll_fn};
    use std::task::Poll;

    timeout(Duration::from_secs(5), async {
        let (client, mut events, agent_reader, mut agent_writer) = acp_pair();
        let prompt = client
            .start_ordered_prompt("session", json!([]))
            .await
            .unwrap();
        let fence = client.start_request("test/fence", json!({})).await.unwrap();
        let mut lines = BufReader::new(agent_reader).lines();
        let prompt_request: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let fence_request: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        write_json(
            &mut agent_writer,
            json!({"method":"session/update","params":{"text":"final reply"}}),
        )
        .await;
        write_json(
            &mut agent_writer,
            json!({"id":prompt_request["id"],"result":{"stopReason":"end_turn"}}),
        )
        .await;
        write_json(
            &mut agent_writer,
            json!({"id":fence_request["id"],"result":{}}),
        )
        .await;

        // The reader has already parsed both replies. Only the event pump is behind.
        fence.response().await.unwrap();
        let response = prompt.response();
        tokio::pin!(response);
        poll_fn(|cx| {
            assert!(response.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert!(matches!(events.try_recv().unwrap(),
            AcpClientEvent::Notification { params, .. } if params["text"] == "final reply"));
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
        assert_eq!(response.await.unwrap()["stopReason"], "end_turn");
    })
    .await
    .expect("ordered prompt timed out");
}

#[tokio::test]
async fn initialize_rejects_unsupported_protocol_version() {
    let (client, _events, agent_reader, mut agent_writer) = acp_pair();
    tokio::spawn(async move {
        let mut lines = BufReader::new(agent_reader).lines();
        let line = lines.next_line().await.unwrap().unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        write_json(
            &mut agent_writer,
            json!({"jsonrpc":"2.0","id":request["id"],"result":{"protocolVersion":7}}),
        )
        .await;
    });
    let error = client
        .initialize("meridian-test", "0.1.0", &capabilities())
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unsupported ACP protocol version 7")
    );
}

#[tokio::test]
async fn final_response_without_trailing_newline_still_completes_request() {
    let (client, _events, mut agent_reader, mut agent_writer) = acp_pair();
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

#[tokio::test]
async fn agent_exit_fails_pending_requests_and_reports_closed() {
    let (client, mut events, agent_reader, agent_writer) = acp_pair();
    tokio::spawn(async move {
        let mut lines = BufReader::new(agent_reader).lines();
        let _ = lines.next_line().await;
        drop(agent_writer);
    });
    let error = timeout(
        Duration::from_secs(5),
        client.request("session/prompt", json!({})),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(error.to_string().contains("input stream ended"));
    let closed = timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap();
    assert!(matches!(closed, Some(AcpClientEvent::Closed { .. })));
    assert!(client.close_reason().is_some());
}

#[tokio::test]
async fn replies_and_notifications_carry_the_order_the_agent_sent_them() {
    let (client, mut events, agent_reader, mut agent_writer) = acp_pair();
    tokio::spawn(async move {
        let mut lines = BufReader::new(agent_reader).lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            let value: Value = serde_json::from_str(&line).unwrap();
            let id = value["id"].clone();
            let update = |text: &str| {
                json!({"jsonrpc":"2.0","method":"session/update","params":{
                    "sessionId":"session-1","update":{"sessionUpdate":text}
                }})
            };
            // One notification before the reply and one after it.
            write_json(&mut agent_writer, update("before")).await;
            write_json(
                &mut agent_writer,
                json!({"jsonrpc":"2.0","id":id,"result":{"configOptions":[]}}),
            )
            .await;
            write_json(&mut agent_writer, update("after")).await;
        }
    });

    let reply = client
        .set_config_option("session-1", "model", json!("smart"))
        .await
        .unwrap();
    let mut seen = Vec::new();
    while seen.len() < 2 {
        let event = timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let AcpClientEvent::Notification { params, seq, .. } = event {
            seen.push((params["update"]["sessionUpdate"].clone(), seq));
        }
    }
    assert_eq!(reply.value, json!({"configOptions":[]}));
    assert_eq!(
        reply.sent_after, 0,
        "nothing had arrived when the request was sent"
    );
    assert_eq!(
        seen,
        vec![
            (json!("before"), reply.seq - 1),
            (json!("after"), reply.seq + 1)
        ]
    );
}

#[tokio::test]
async fn session_load_replies_after_the_replayed_history_is_taken() {
    let (client, mut events, agent_reader, mut agent_writer) = acp_pair();
    tokio::spawn(async move {
        let mut lines = BufReader::new(agent_reader).lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            let value: Value = serde_json::from_str(&line).unwrap();
            write_json(
                &mut agent_writer,
                json!({"jsonrpc":"2.0","method":"session/update","params":{
                    "sessionId":"session-1","update":{"sessionUpdate":"agent_message_chunk"}
                }}),
            )
            .await;
            write_json(
                &mut agent_writer,
                json!({"jsonrpc":"2.0","id":value["id"],"result":{}}),
            )
            .await;
        }
    });

    let load = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .session_load("session-1", "/tmp", json!([]), Value::Null)
                .await
        }
    });
    // The reply waits behind the replayed update until it is consumed.
    let replayed = timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        replayed,
        AcpClientEvent::Notification { seq: 1, .. }
    ));
    let reader = tokio::spawn(async move { while events.recv().await.is_some() {} });
    let loaded = timeout(Duration::from_secs(5), load)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(loaded.seq, 2);
    reader.abort();
}
