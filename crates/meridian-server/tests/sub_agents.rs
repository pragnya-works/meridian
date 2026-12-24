//! End to end: stopping one sub-agent and writing to it while the turn runs.
//!
//! Everything is real except the agent's script: the WebSocket API, the
//! runtime, the database on disk, the Codex provider and a child process that
//! speaks its protocol. This binary is also that process when started with
//! `MERIDIAN_CODEX_MOCK_SERVER`, which is why it has no test harness.

#[path = "support/app.rs"]
mod app;
#[path = "../../meridian-provider/src/bin/codex_mock_server.rs"]
mod mock_server;
#[path = "support/scripted.rs"]
mod scripted;
#[path = "support/single.rs"]
mod single;

use app::{App, item, launch};
use scripted::{reply, run};

use chrono::Utc;
use meridian_core::domain::{RunStatus, ThreadState, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{CommandId, ThreadId, TurnItemId};
use meridian_core::orchestration::{OrchestrationCommand, Orchestrator};
use meridian_provider::ProviderDriver;
use meridian_provider::codex::{CodexConfig, CodexProvider};
use meridian_store::Store;
use serde_json::{Value, json};
use std::sync::Arc;

const AS_AGENT: &str = "MERIDIAN_CODEX_MOCK_SERVER";

fn main() {
    meridian_testkit::agent_or_test(
        "sub_agents_are_stopped_and_messaged_while_the_turn_runs",
        AS_AGENT,
        mock_server::main,
        || {
            run(async {
                tokio::join!(
                    one_is_stopped_and_the_turn_goes_on(),
                    messages_arrive_in_order_and_once(),
                    a_message_the_agent_passes_on_is_delivered_once_it_did(),
                    what_does_not_arrive_says_why(),
                    requests_that_make_no_sense_change_nothing(),
                )
            });
            a_message_on_its_way_when_the_app_quits_is_not_sent_later();
        },
    );
}

/// The Codex provider, with this binary as its app-server.
fn codex() -> Arc<dyn ProviderDriver> {
    Arc::new(CodexProvider::new(CodexConfig {
        instance_id: "codex".into(),
        display_name: "Codex".into(),
        program: std::env::current_exe().unwrap().display().to_string(),
        args: vec![],
        env: vec![(AS_AGENT.into(), "1".into())],
    }))
}

fn spawned(child: &str) -> [Value; 2] {
    [
        json!({"method": "item/completed", "params": {"threadId": "$ROOT", "turnId": "$TURN",
            "item": {"type": "subAgentActivity", "id": format!("spawn-{child}"), "kind": "started",
                     "agentThreadId": child, "agentPath": format!("/root/{child}")}}}),
        json!({"method": "turn/started", "params": {"threadId": child,
            "turn": {"id": format!("{child}-turn"), "status": "inProgress", "items": []}}}),
    ]
}

fn runs(thread: &str, turn: &str, name: &str) -> Value {
    json!({"method": "item/started", "params": {"threadId": thread, "turnId": turn, "item": {
        "type": "commandExecution", "id": name, "command": name, "cwd": "/work",
        "status": "inProgress", "commandActions": [], "aggregatedOutput": null}}})
}

fn ended(thread: &str, turn: &str, status: &str) -> Value {
    json!({"method": "turn/completed", "params": {"threadId": thread,
        "turn": {"id": turn, "status": status, "error": null, "items": []}}})
}

/// The agent repeats what it received and ends its turn.
fn wraps_up() -> [Value; 2] {
    [
        json!({"method": "item/completed", "params": {"threadId": "$ROOT", "turnId": "$TURN",
            "item": {"type": "agentMessage", "id": "m", "text": "$RECEIVED"}}}),
        ended("$ROOT", "$TURN", "completed"),
    ]
}

fn script(parts: impl IntoIterator<Item = Vec<Value>>) -> Value {
    parts.into_iter().flatten().collect()
}

async fn one_is_stopped_and_the_turn_goes_on() {
    let app = App::new(codex()).await;
    app.play(script([
        spawned("one").into(),
        spawned("two").into(),
        vec![runs("one", "one-turn", "make"), json!({"await": 1})],
        // Codex takes its time: the request shows until the sub-agent ends.
        vec![runs("two", "two-turn", "asked"), json!({"await": 3})],
        vec![ended("one", "one-turn", "interrupted")],
        vec![ended("two", "two-turn", "completed")],
        wraps_up().into(),
    ]))
    .await;
    app.call_shown("make").await;
    let (one, two) = (
        app.call_shown("Delegate to one").await,
        app.call_shown("Delegate to two").await,
    );
    app.stop(&one).await.unwrap();
    app.stop(&one).await.unwrap();
    app.call_shown("asked").await;
    let state = app.load().await;
    assert!(item(&state, &one).stop_requested());
    assert_eq!(item(&state, &one).status, TurnItemStatus::Streaming);
    assert!(!item(&state, &two).stop_requested());
    assert_eq!(state.runs[0].status, RunStatus::Running);
    let refused = app
        .tell(&one, &TurnItemId::new(), "wait")
        .await
        .unwrap_err();
    assert!(refused.contains("no longer working"), "{refused}");
    app.tell(&two, &TurnItemId::new(), "carry on")
        .await
        .unwrap();

    let state = app.finished().await;
    assert_eq!(state.runs[0].status, RunStatus::Completed);
    assert_eq!(item(&state, &one).status, TurnItemStatus::Cancelled);
    assert!(!item(&state, &one).stop_requested());
    assert_eq!(item(&state, &two).status, TurnItemStatus::Completed);
    let heard = reply(&state);
    assert_eq!(heard.len(), 3);
    assert_eq!(heard[0], json!({"interrupt": "one"}));
    assert!(heard.contains(&json!({"steer": "two", "turn": "two-turn", "text": "carry on"})));
    // The agent learns that it need not wait.
    let told = "The user stopped the sub-agent /root/one";
    let told = |heard: &Value| {
        heard["text"]
            .as_str()
            .is_some_and(|text| text.starts_with(told))
    };
    assert_eq!(heard.iter().filter(|heard| told(heard)).count(), 1);
    let late = app.stop(&two).await.unwrap_err();
    assert!(late.contains("no longer working"), "{late}");
}

async fn messages_arrive_in_order_and_once() {
    let app = App::new(codex()).await;
    app.play(script([
        spawned("one").into(),
        spawned("two").into(),
        vec![runs("two", "two-turn", "make"), json!({"await": 7})],
        vec![ended("one", "one-turn", "completed")],
        vec![ended("two", "two-turn", "completed")],
        wraps_up().into(),
    ]))
    .await;
    app.call_shown("make").await;
    let one = app.call_shown("Delegate to one").await;
    let two = app.call_shown("Delegate to two").await;
    let texts = [
        "first",
        "second",
        " third\n\"quoted\" — ünïcode ",
        "fourth",
        "fifth",
        "sixth",
    ];
    let mut sent = vec![];
    for text in texts {
        let id = TurnItemId::new();
        app.tell(&one, &id, text).await.unwrap();
        // A client that lost the answer asks again.
        app.tell(&one, &id, text).await.unwrap();
        sent.push(id);
    }
    app.tell(&two, &TurnItemId::new(), "other").await.unwrap();

    let state = app.finished().await;
    let received = reply(&state);
    let to_one = received
        .iter()
        .filter(|message| message["steer"] == "one")
        .map(|message| message["text"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(to_one, texts);
    assert_eq!(received.len(), texts.len() + 1);
    let state = app
        .wait(|state| {
            let on_its_way = |id| item(state, id).status == TurnItemStatus::Streaming;
            !sent.iter().any(on_its_way)
        })
        .await;
    for (id, text) in sent.iter().zip(texts) {
        let message = item(&state, id);
        assert_eq!(message.status, TurnItemStatus::Completed);
        assert_eq!(message.text.as_deref(), Some(text));
        assert_eq!(message.parent_item_id.as_ref(), Some(&one));
    }
    // The conversation is still one question and one answer.
    assert_eq!(state.messages.len(), 2);
}

/// Codex lets only the agent write to some sub-agents.
async fn a_message_the_agent_passes_on_is_delivered_once_it_did() {
    for passed_on in [true, false] {
        let app = App::new(codex()).await;
        let interacted = json!({"method": "item/completed", "params": {
            "threadId": "$ROOT", "turnId": "$TURN", "item": {
                "type": "subAgentActivity", "id": "pass", "kind": "interacted",
                "agentThreadId": "kept-one", "agentPath": "/root/kept-one"
            }
        }});
        app.play(script([
            spawned("kept-one").into(),
            spawned("two").into(),
            vec![runs("two", "two-turn", "make"), json!({"await": 1})],
            vec![runs("two", "two-turn", "asked"), json!({"await": 2})],
            passed_on.then_some(interacted).into_iter().collect(),
            vec![ended("kept-one", "kept-one-turn", "completed")],
            vec![ended("two", "two-turn", "completed")],
            wraps_up().into(),
        ]))
        .await;
        app.call_shown("make").await;
        let one = app.call_shown("Delegate to kept-one").await;
        let two = app.call_shown("Delegate to two").await;
        let id = TurnItemId::new();
        app.tell(&one, &id, "look at the lexer").await.unwrap();
        // The agent has it, the sub-agent does not.
        app.call_shown("asked").await;
        let state = app.load().await;
        assert_eq!(item(&state, &id).status, TurnItemStatus::Streaming);
        app.tell(&two, &TurnItemId::new(), "carry on")
            .await
            .unwrap();

        let state = app.finished().await;
        assert_eq!(state.runs[0].status, RunStatus::Completed);
        let heard = reply(&state);
        let text = heard[0]["text"].as_str().unwrap();
        assert!(text.contains("the sub-agent /root/kept-one in"), "{text}");
        assert!(text.ends_with("\n\nlook at the lexer"), "{text}");
        let state = app
            .wait(|state| item(state, &id).status != TurnItemStatus::Streaming)
            .await;
        let delivered = item(&state, &id).status == TurnItemStatus::Completed;
        assert_eq!(delivered, passed_on);
        // What the agent was asked to do is not the user's in the chat.
        assert_eq!(state.messages.len(), 2);
    }
}

async fn what_does_not_arrive_says_why() {
    let app = App::new(codex()).await;
    app.play(script([
        spawned("stuck").into(),
        vec![runs("stuck", "stuck-turn", "make"), json!({"await": 3})],
        vec![runs("stuck", "stuck-turn", "heard"), json!({"await": 4})],
        vec![ended("stuck", "stuck-turn", "completed")],
        wraps_up().into(),
    ]))
    .await;
    app.call_shown("make").await;
    let stuck = app.call_shown("Delegate to stuck").await;
    let (late, refused) = (TurnItemId::new(), TurnItemId::new());
    app.tell(&stuck, &late, "too late").await.unwrap();
    app.tell(&stuck, &refused, "refused").await.unwrap();
    app.stop(&stuck).await.unwrap();
    let failure = |state: &ThreadState| {
        let mut items = state.turn_items.iter();
        items.find(|item| item.kind == TurnItemKind::Error).cloned()
    };
    let state = app
        .wait(|state| {
            let settled = |id| item(state, id).status != TurnItemStatus::Streaming;
            failure(state).is_some() && settled(&late) && settled(&refused)
        })
        .await;
    let error = failure(&state).unwrap();
    assert_eq!(error.parent_item_id.as_ref(), Some(&stuck));
    let text = error.text.as_deref().unwrap();
    assert!(text.starts_with("Couldn’t stop this sub-agent."), "{text}");
    assert!(!item(&state, &stuck).stop_requested());
    for (id, status, reason) in [
        (&late, TurnItemStatus::Failed, "This sub-agent was not"),
        // It may have arrived, so it does not count as undelivered.
        (&refused, TurnItemStatus::Cancelled, "Codex did not confirm"),
    ] {
        let message = item(&state, id);
        assert_eq!(message.status, status);
        let error = message.payload.as_ref().unwrap()["error"].as_str().unwrap();
        assert!(error.starts_with(reason), "{error}");
    }
    // It works on and still takes messages.
    app.tell(&stuck, &TurnItemId::new(), "go on").await.unwrap();
    let state = app.finished().await;
    assert_eq!(state.runs[0].status, RunStatus::Completed);
    assert_eq!(item(&state, &stuck).status, TurnItemStatus::Completed);
}

async fn requests_that_make_no_sense_change_nothing() {
    let app = App::new(codex()).await;
    app.play(script([
        spawned("one").into(),
        vec![runs("one", "one-turn", "make"), json!({"await": 1})],
        vec![ended("one", "one-turn", "completed")],
        wraps_up().into(),
    ]))
    .await;
    app.call_shown("make").await;
    let one = app.call_shown("Delegate to one").await;
    let before = app.load().await;
    let id = TurnItemId::new();
    let refused = [
        app.tell(&one, &id, "").await,
        app.tell(&one, &id, " \n").await,
        app.tell(&TurnItemId::new(), &id, "hi").await,
        app.stop(&TurnItemId::new()).await,
        app.call("sub-agent.stop", json!({"thread_id": app.thread_id}))
            .await,
        app.call(
            "sub-agent.stop",
            json!({"thread_id": ThreadId::new(), "item_id": one}),
        )
        .await,
        app.call(
            "sub-agent.stop",
            json!({"thread_id": app.thread_id, "item_id": "nonsense"}),
        )
        .await,
        app.call(
            "sub-agent.message",
            json!({"thread_id": app.thread_id, "item_id": one,
                                             "message_id": id}),
        )
        .await,
        app.call("sub-agent.message", json!(null)).await,
    ];
    for answer in refused {
        answer.unwrap_err();
    }
    assert_eq!(app.load().await, before);
    app.stop(&one).await.unwrap();
    app.finished().await;
}

fn a_message_on_its_way_when_the_app_quits_is_not_sent_later() {
    let (data, thread_id, one) = run(async {
        let app = App::new(codex()).await;
        app.play(script([
            spawned("one").into(),
            vec![runs("one", "one-turn", "make")],
        ]))
        .await;
        app.call_shown("make").await;
        let one = app.call_shown("Delegate to one").await;
        (app.data, app.thread_id, one)
    });

    // The requests were committed and the app was gone before anyone heard.
    let message = TurnItemId::new();
    run(async {
        let store = Store::open(data.path().join("state.sqlite")).await.unwrap();
        for command in [
            OrchestrationCommand::SubAgentMessage {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                item_id: one.clone(),
                message_id: message.clone(),
                text: "are you there?".into(),
            },
            OrchestrationCommand::SubAgentStop {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                item_id: one.clone(),
            },
        ] {
            let state = store.load_thread(thread_id.clone()).await.unwrap();
            let decision = Orchestrator::decide(&state, &command, Utc::now()).unwrap();
            store.append_command(command, decision).await.unwrap();
        }
    });

    run(async {
        let app = App {
            runtime: launch(data.path(), vec![codex()]).await,
            data,
            thread_id,
        };
        let state = app.finished().await;
        assert_ne!(state.runs[0].status, RunStatus::Completed);
        assert_eq!(item(&state, &message).status, TurnItemStatus::Cancelled);
        assert!(!item(&state, &one).stop_requested());
        let mut items = state.turn_items.iter();
        assert!(!items.any(|item| item.kind == TurnItemKind::Error));
        // The thread goes on, and neither request comes back to life.
        let thread_id = app.thread_id.clone();
        app.runtime.resume_queue(thread_id).await.unwrap();
        app.play(json!("hello")).await;
        let state = app
            .wait(|state| state.runs.len() == 2 && state.runs[1].status.is_terminal())
            .await;
        assert_eq!(state.runs[1].status, RunStatus::Completed);
        assert_eq!(item(&state, &message).status, TurnItemStatus::Cancelled);
    });
}
