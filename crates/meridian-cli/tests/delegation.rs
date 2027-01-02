#![cfg(unix)]

#[path = "support/model.rs"]
mod model;
#[path = "../../meridian-server/tests/support/opencode_driver.rs"]
mod opencode_driver;
#[path = "delegation/own_servers.rs"]
mod own_servers;
#[path = "support/stage.rs"]
mod stage;

use meridian_core::domain::{RuntimeMode, TurnItemKind, TurnItemStatus};
use meridian_server::{ADDRESS_VAR, TOKEN_VAR};
use model::ANSWER;
use stage::{Agent, DEADLINE, Stage, claude, codex, ended, opencode};
use std::path::Path;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::time::timeout;

fn relay(home: &Path) -> Command {
    let mut relay = Command::new(env!("CARGO_BIN_EXE_meridian"));
    relay
        .arg("mcp-delegate")
        .env("HOME", home)
        .env_remove(ADDRESS_VAR)
        .env_remove(TOKEN_VAR)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    relay
}

#[tokio::test]
async fn the_relay_carries_both_directions_until_one_side_goes() {
    let home = tempfile::tempdir().unwrap();
    for server_goes in [true, false] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mut child = relay(home.path())
            .env(ADDRESS_VAR, listener.local_addr().unwrap().to_string())
            .env(TOKEN_VAR, "the-token")
            .spawn()
            .unwrap();
        let (stream, _) = timeout(DEADLINE, listener.accept()).await.unwrap().unwrap();
        let (read, mut write) = stream.into_split();
        let mut from_agent = BufReader::new(read).lines();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let token = timeout(DEADLINE, from_agent.next_line()).await.unwrap();
        assert_eq!(token.unwrap().as_deref(), Some("the-token"));
        stdin.write_all(b"ask\n").await.unwrap();
        let asked = timeout(DEADLINE, from_agent.next_line()).await.unwrap();
        assert_eq!(asked.unwrap().as_deref(), Some("ask"));
        write.write_all(b"answer\n").await.unwrap();
        let answered = timeout(DEADLINE, stdout.next_line()).await.unwrap();
        assert_eq!(answered.unwrap().as_deref(), Some("answer"));
        if server_goes {
            drop((from_agent, write));
        } else {
            drop(stdin);
        }
        let status = timeout(DEADLINE, child.wait()).await;
        let status = status.expect("the relay outlived a side").unwrap();
        assert!(status.success(), "server went: {server_goes}");
    }
}

#[tokio::test]
async fn the_relay_fails_when_it_was_not_started_by_meridian() {
    let home = tempfile::tempdir().unwrap();
    let status = timeout(DEADLINE, relay(home.path()).status()).await;
    assert!(!status.unwrap().unwrap().success());
}

async fn delegates(agent: Agent, mode: RuntimeMode) {
    let stage = Stage::new(agent, mode).await;
    stage.say("DELEGATE Scout answer").await;
    let state = stage.wait(ended).await;
    let rows: Vec<_> = state
        .turn_items
        .iter()
        .filter(|item| item.launches_agent() && item.title.as_deref() == Some("Scout"))
        .collect();
    assert_eq!(rows.len(), 1, "{state:#?}");
    assert_eq!(rows[0].status, TurnItemStatus::Completed, "{state:#?}");
    let said: String = state
        .turn_items
        .iter()
        .filter(|item| {
            item.parent_item_id.as_ref() == Some(&rows[0].id)
                && item.kind == TurnItemKind::AssistantMessage
        })
        .filter_map(|item| item.text.as_deref())
        .collect();
    assert_eq!(said, ANSWER);
    let report = stage
        .model
        .asked(|ask| ask.users.contains("sub-agents of yours have finished"))
        .await;
    assert!(report.users.contains(ANSWER), "{}", report.users);
    assert!(state.turn_items.iter().all(|item| !item.status.is_open()));
}

async fn stops(agent: Agent) {
    let stage = Stage::new(agent, RuntimeMode::FullAccess).await;
    stage.say("DELEGATE Scout hold").await;
    stage
        .model
        .asked(|ask| ask.users.contains("CHILD hold"))
        .await;
    let state = stage
        .wait(|state| state.turn_items.iter().any(|item| item.launches_agent()))
        .await;
    let row = state.turn_items.iter().find(|item| item.launches_agent());
    let row = row.unwrap().id.clone();
    stage
        .runtime
        .stop_sub_agent(stage.thread_id.clone(), row.clone())
        .await
        .unwrap();
    let state = stage.wait(ended).await;
    let row = state.turn_items.iter().find(|item| item.id == row).unwrap();
    assert_eq!(row.status, TurnItemStatus::Cancelled, "{state:#?}");
    assert!(state.turn_items.iter().all(|item| !item.status.is_open()));
}

#[tokio::test]
#[ignore = "requires codex on PATH"]
async fn real_codex_delegates_to_a_sub_agent() {
    delegates(codex, RuntimeMode::FullAccess).await;
}

#[tokio::test]
#[ignore = "requires codex on PATH"]
async fn real_codex_delegates_when_it_must_ask_first() {
    delegates(codex, RuntimeMode::ApprovalRequired).await;
}

#[tokio::test]
#[ignore = "requires codex on PATH"]
async fn real_codex_sub_agent_can_be_stopped() {
    stops(codex).await;
}

#[tokio::test]
#[ignore = "requires opencode on PATH"]
async fn real_opencode_delegates_to_a_sub_agent() {
    delegates(opencode, RuntimeMode::FullAccess).await;
}

#[tokio::test]
#[ignore = "requires opencode on PATH"]
async fn real_opencode_delegates_when_it_must_ask_first() {
    delegates(opencode, RuntimeMode::ApprovalRequired).await;
}

#[tokio::test]
#[ignore = "requires opencode on PATH"]
async fn real_opencode_sub_agent_can_be_stopped() {
    stops(opencode).await;
}

#[tokio::test]
#[ignore = "requires claude and claude-agent-acp on PATH"]
async fn real_claude_delegates_to_a_sub_agent() {
    delegates(claude, RuntimeMode::FullAccess).await;
}

#[tokio::test]
#[ignore = "requires claude and claude-agent-acp on PATH"]
async fn real_claude_delegates_when_it_must_ask_first() {
    delegates(claude, RuntimeMode::ApprovalRequired).await;
}

#[tokio::test]
#[ignore = "requires claude and claude-agent-acp on PATH"]
async fn real_claude_sub_agent_can_be_stopped() {
    stops(claude).await;
}
