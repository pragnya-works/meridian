//! End to end: stopping a sub-agent of an ACP agent that runs each in a session
//! of its own, as Claude Code does.
//!
//! Everything is real except the agent's script: the WebSocket API, the
//! runtime, the database on disk, the ACP provider and a child process that
//! speaks the protocol. This binary is also that process when started with
//! `MERIDIAN_ACP_MOCK_AGENT`, which is why it has no test harness.

#[path = "support/app.rs"]
mod app;
#[path = "../../meridian-provider/src/bin/acp_mock_agent.rs"]
mod mock_agent;
#[path = "support/scripted.rs"]
mod scripted;
#[path = "support/single.rs"]
mod single;

use app::{App, item};
use meridian_core::domain::{RunStatus, TurnItemStatus};
use meridian_provider::ProviderDriver;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use scripted::{reply, run};
use serde_json::{Value, json};
use std::sync::Arc;

const AS_AGENT: &str = "MERIDIAN_ACP_MOCK_AGENT";

fn main() {
    meridian_testkit::agent_or_test(
        "a_sub_agent_in_its_own_session_is_stopped",
        AS_AGENT,
        mock_agent::main,
        || run(a_sub_agent_in_its_own_session_is_stopped()),
    );
}

fn agent() -> Arc<dyn ProviderDriver> {
    Arc::new(AcpProvider::new(AcpProviderConfig {
        instance_id: "acp".into(),
        display_name: "ACP".into(),
        program: std::env::current_exe().unwrap().display().to_string(),
        args: vec![],
        env: vec![(AS_AGENT.into(), "1".into())],
        mcp_servers: json!([]),
    }))
}

fn update(session: &str, update: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": "session/update",
           "params": {"sessionId": session, "update": update}})
}

fn launched(child: &str, capabilities: Value) -> [Value; 3] {
    let call = format!("call-{child}");
    [
        update(
            "$SESSION",
            json!({"sessionUpdate": "tool_call", "toolCallId": call,
                   "title": format!("launch {child}"), "status": "completed"}),
        ),
        update(
            "$SESSION",
            json!({"sessionUpdate": "subagent_update", "sessionId": child,
                   "capabilities": capabilities, "state": {"state": "running"}}),
        ),
        update(
            "$SESSION",
            json!({"sessionUpdate": "session_message", "messageId": call,
                   "senderSessionId": "$SESSION", "recipientSessionId": child}),
        ),
    ]
}

fn idle(child: &str, reason: &str) -> Value {
    update(
        "$SESSION",
        json!({"sessionUpdate": "subagent_update", "sessionId": child,
               "state": {"state": "idle", "stopReason": reason}}),
    )
}

async fn a_sub_agent_in_its_own_session_is_stopped() {
    let app = App::new(agent()).await;
    let mut script = vec![];
    script.extend(launched("one", json!({"cancel": {}})));
    script.extend(launched("fixed", json!({})));
    script.extend([
        // The prompt returns while both work.
        json!({"jsonrpc": "2.0", "id": "$PROMPT", "result": {"stopReason": "end_turn"}}),
        json!({"await": 1}),
        idle("one", "cancelled"),
        idle("fixed", "end_turn"),
        update(
            "$SESSION",
            json!({"sessionUpdate": "agent_message_chunk",
                   "content": {"type": "text", "text": "$RECEIVED"}}),
        ),
    ]);
    app.play(Value::from(script)).await;
    let one = app.call_shown("launch one").await;
    let fixed = app.call_shown("launch fixed").await;
    let state = app
        .wait(|state| item(state, &one).stoppable() && state.runs[0].status == RunStatus::Running)
        .await;
    assert!(!item(&state, &fixed).stoppable());

    // Only the one the agent offers to stop, and nobody can write to either.
    let refused = app.stop(&fixed).await.unwrap_err();
    assert!(refused.contains("cannot stop one"), "{refused}");
    let refused = app.tell(&one, &Default::default(), "hi").await.unwrap_err();
    assert!(refused.contains("does not take messages"), "{refused}");

    app.stop(&one).await.unwrap();
    let state = app.finished().await;
    assert_eq!(state.runs[0].status, RunStatus::Completed);
    assert_eq!(item(&state, &one).status, TurnItemStatus::Cancelled);
    assert!(!item(&state, &one).stop_requested());
    assert_eq!(item(&state, &fixed).status, TurnItemStatus::Completed);
    assert_eq!(reply(&state), [json!({"cancel": "one"})]);
}
