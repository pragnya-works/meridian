//! Failures, limits, and what the tool server refuses.

use crate::delegating::{Setup, Stage, delegate, replies, row, script};
use crate::{Test, scenario};
use meridian_core::domain::{RunStatus, TurnItemKind, TurnItemStatus};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::{Duration, timeout};

pub const TESTS: &[Test] = &[
    ("a_sub_agent_that_fails_is_reported_as_failed", || {
        scenario(fails("fail"))
    }),
    (
        "a_sub_agent_whose_process_dies_is_reported_as_failed",
        || scenario(fails("crash")),
    ),
    ("a_turn_that_fails_takes_its_sub_agents_with_it", || {
        scenario(parent_fails(json!({"fail": "gave up"})))
    }),
    ("an_agent_that_dies_takes_its_sub_agents_with_it", || {
        scenario(parent_fails(json!({"crash": true})))
    }),
    ("one_turn_starts_only_so_many_sub_agents", || {
        scenario(many())
    }),
    ("the_tools_are_refused_once_the_turn_is_over", || {
        scenario(afterwards())
    }),
    ("the_tool_server_refuses_what_it_should", || {
        scenario(refusals())
    }),
];

async fn fails(how: &str) {
    let stage = Stage::new(Setup::default()).await;
    let step = match how {
        "fail" => json!({"fail": "the model is out of reach"}),
        _ => json!({"crash": true}),
    };
    stage
        .turn(json!([
            delegate("Doomed", json!([{"say": "trying"}, step])),
            delegate("Fine", json!([{"say": "fine"}])),
        ]))
        .await;
    let state = stage.completed().await;
    let doomed = row(&state, "Doomed").unwrap();
    assert_eq!(doomed.status, TurnItemStatus::Failed);
    assert_eq!(
        row(&state, "Fine").unwrap().status,
        TurnItemStatus::Completed
    );
    let error = state.turn_items.iter().find(|item| {
        item.parent_item_id.as_ref() == Some(&doomed.id) && item.kind == TurnItemKind::Error
    });
    let error = error.expect("the row says why").text.clone().unwrap();
    assert!(!error.is_empty());
    if how == "fail" {
        assert!(error.contains("the model is out of reach"), "{error}");
    }
    let replies = replies(&state);
    assert!(
        replies.contains("status=\"failed\">\nTask: Doomed"),
        "{replies}"
    );
}

async fn parent_fails(end: Value) {
    let stage = Stage::new(Setup::default()).await;
    let nested = json!([delegate("Deeper", json!([{"gate": "deeper"}]))]);
    stage
        .turn(json!([delegate("Child", nested), {"gate": "parent"}, end]))
        .await;
    stage.gates.arrived("deeper").await;
    stage.gates.open("parent").await;
    stage.gates.abandoned("deeper").await;
    let state = stage.done().await;
    assert_eq!(state.runs[0].status, RunStatus::Failed, "{state:#?}");
    for title in ["Child", "Deeper"] {
        let status = row(&state, title).unwrap().status.clone();
        assert_eq!(status, TurnItemStatus::Cancelled, "{title}");
    }
}

async fn many() {
    let stage = Stage::new(Setup::default()).await;
    let steps: Vec<_> = (0..26)
        .map(|n| delegate(&format!("Task {n}"), json!([])))
        .collect();
    stage.turn(json!(steps)).await;
    let state = stage.completed().await;
    let rows = state.turn_items.iter().filter(|item| item.launches_agent());
    assert_eq!(rows.count(), 24);
    let replies = replies(&state);
    let refused = "delegate_task failed: This turn has started 24 sub-agents";
    assert_eq!(replies.matches(refused).count(), 2, "{replies}");
}

async fn afterwards() {
    let stage = Stage::new(Setup::default()).await;
    let late = json!({"name": "delegate_task",
                      "arguments": {"task": script(json!([]))}});
    stage
        .turn(json!([
            delegate("In time", json!([])),
            {"later": late},
        ]))
        .await;
    let state = stage.completed().await;
    stage.gates.open("later").await;
    stage.gates.arrived("refused").await;
    stage.gates.open("refused").await;
    let after = stage.app.load().await;
    assert_eq!(after.turn_items.len(), state.turn_items.len());
}

/// Speaks to the tool server directly, as a process that got hold of its
/// address could.
struct Line(BufReader<TcpStream>);

impl Line {
    async fn connect(address: &str, token: &str) -> Self {
        let mut line = Self(BufReader::new(TcpStream::connect(address).await.unwrap()));
        line.send(token).await;
        line
    }

    async fn send(&mut self, text: &str) {
        let text = format!("{text}\n");
        // A server that already hung up refuses the write.
        let _ = self.0.get_mut().write_all(text.as_bytes()).await;
    }

    /// The next response, or `None` once the server has hung up.
    async fn next(&mut self) -> Option<Value> {
        let mut text = String::new();
        let read = timeout(Duration::from_secs(20), self.0.read_line(&mut text));
        match read.await.expect("no answer and no hang up") {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(serde_json::from_str(&text).unwrap()),
        }
    }

    async fn call(&mut self, name: &str, arguments: Value) -> (bool, String) {
        let request = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
                             "params": {"name": name, "arguments": arguments}});
        self.send(&request.to_string()).await;
        let response = self.next().await.unwrap();
        let result = &response["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        (result["isError"] == true, text.to_owned())
    }
}

async fn refusals() {
    let stage = Stage::new(Setup::default()).await;
    stage
        .turn(json!([{"server": true}, {"gate": "parent"}]))
        .await;
    stage.gates.arrived("parent").await;
    let state = stage.app.wait(|state| !replies(state).is_empty()).await;
    let servers: Value = serde_json::from_str(&replies(&state)).unwrap();
    let variable = |name: &str| {
        let env = servers[0]["env"].as_array().unwrap();
        let pair = env.iter().find(|pair| pair["name"] == name).unwrap();
        pair["value"].as_str().unwrap().to_owned()
    };
    let address = variable(meridian_server::ADDRESS_VAR);
    let token = variable(meridian_server::TOKEN_VAR);
    assert!(address.starts_with("127.0.0.1:"), "{address}");
    assert_eq!(token.len(), 64);

    for wrong in ["", "guess", &token[1..]] {
        let mut line = Line::connect(&address, wrong).await;
        line.send(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
            .await;
        assert_eq!(line.next().await, None, "{wrong:?} was let in");
    }

    let mut line = Line::connect(&address, &token).await;
    line.send("not json").await;
    assert_eq!(line.next().await.unwrap()["error"]["code"], -32700);
    line.send(r#"{"jsonrpc":"2.0","id":2,"method":"resources/list"}"#)
        .await;
    assert_eq!(line.next().await.unwrap()["error"]["code"], -32601);

    let (failed, reason) = line.call("remove_everything", json!({})).await;
    assert!(failed && reason.contains("no tool named"), "{reason}");
    for arguments in [json!({}), json!({"task": "   "}), json!({"task": 5})] {
        let (failed, reason) = line.call("delegate_task", arguments).await;
        assert!(failed && reason.contains("must say what to do"), "{reason}");
    }
    let huge = "x".repeat(32 * 1024 + 1);
    let (failed, reason) = line.call("delegate_task", json!({"task": huge})).await;
    assert!(failed && reason.contains("at most 32768 bytes"), "{reason}");
    assert!(row(&stage.app.load().await, "x").is_none());

    // As much as a task may be, with a title to shorten.
    let most = "x".repeat(32 * 1024);
    let title = "long title ".repeat(20);
    let arguments = json!({"task": most, "title": title});
    let (failed, reason) = line.call("delegate_task", arguments).await;
    assert!(!failed, "{reason}");

    let mut flood = Line::connect(&address, &token).await;
    flood.send(&"y".repeat(300 * 1024)).await;
    assert_eq!(flood.next().await, None, "an endless request was read");

    stage.gates.open("parent").await;
    let state = stage.completed().await;
    let long = state.turn_items.iter().find(|item| item.launches_agent());
    let title = long.unwrap().title.clone().unwrap();
    assert_eq!(title.chars().count(), 80);
}
