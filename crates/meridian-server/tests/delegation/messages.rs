//! Writing to sub-agents and to the agent that waits for them, and what
//! sub-agents ask of the user.

use crate::app::item;
use crate::delegating::{Setup, Stage, delegate, replies, row, rows_in, said};
use crate::{Test, scenario};
use meridian_core::domain::{
    PermissionDecision, RuntimeMode, ThreadState, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, TurnItemId};
use meridian_server::DispatchMessageInput;
use serde_json::{Value, json};

pub const TESTS: &[Test] = &[
    ("a_working_sub_agent_takes_a_message", || {
        scenario(working(true))
    }),
    ("a_sub_agent_that_cannot_be_steered_takes_a_message", || {
        scenario(working(false))
    }),
    (
        "a_message_to_a_waiting_sub_agent_goes_with_its_task",
        || scenario(queued()),
    ),
    ("a_sub_agent_that_waits_for_its_own_takes_a_message", || {
        scenario(waiting())
    }),
    ("a_finished_sub_agent_takes_no_message", || {
        scenario(finished())
    }),
    ("the_thread_is_written_to_while_its_agent_waits", || {
        scenario(thread())
    }),
    ("a_sub_agent_asks_the_user_and_is_answered", || {
        scenario(approval(PermissionDecision::Accept, "yes"))
    }),
    ("a_sub_agent_refused_by_the_user_is_told", || {
        scenario(approval(PermissionDecision::Decline, "no"))
    }),
    ("stopping_a_sub_agent_that_asks_closes_the_request", || {
        scenario(stopped_while_asking())
    }),
    ("a_sub_agent_may_do_no_more_than_its_thread", || {
        scenario(access())
    }),
];

/// Waits for the message `id` below a sub-agent to be delivered.
async fn delivered(stage: &Stage, id: &TurnItemId) -> ThreadState {
    let id = id.clone();
    stage
        .app
        .wait(move |state| {
            state.turn_items.iter().any(|item| {
                item.id == id
                    && item.kind == TurnItemKind::UserMessage
                    && item.status == TurnItemStatus::Completed
            })
        })
        .await
}

async fn working(steers: bool) {
    let stage = Stage::new(Setup {
        steers,
        ..Setup::default()
    })
    .await;
    let work = if steers {
        json!([{"gate": "busy"}, {"steered": true}])
    } else {
        json!([{"gate": "busy"}, {"say": "never reached"}])
    };
    stage.turn(json!([delegate("Worker", work)])).await;
    stage.gates.arrived("busy").await;
    let worker = stage.row("Worker").await;
    let id = TurnItemId::new();
    stage.app.tell(&worker, &id, "look at tests").await.unwrap();
    if steers {
        stage.gates.open("busy").await;
    } else {
        // Its prompt is cancelled, and the message is its next.
        stage.gates.abandoned("busy").await;
    }
    delivered(&stage, &id).await;
    let state = stage.completed().await;
    let heard = said(&state, &worker);
    if steers {
        assert_eq!(heard, "steered: look at tests");
    } else {
        assert_eq!(heard, "got: look at tests");
    }
    assert_eq!(
        row(&state, "Worker").unwrap().status,
        TurnItemStatus::Completed
    );
    let replies = replies(&state);
    assert!(
        replies.contains(&format!("Task: Worker\n{heard}")),
        "{replies}"
    );
}

async fn queued() {
    let stage = Stage::new(Setup::default()).await;
    let mut steps: Vec<Value> = (0..6)
        .map(|n| delegate(&format!("Task {n}"), json!([{"gate": "place"}])))
        .collect();
    steps.push(delegate("Late", json!([{"prompt": true}])));
    stage.turn(json!(steps)).await;
    rows_in(&stage, TurnItemStatus::Pending, 1).await;
    let late = stage.row("Late").await;
    assert!(item(&stage.app.load().await, &late).is_queued());
    let id = TurnItemId::new();
    stage.app.tell(&late, &id, "be brief").await.unwrap();
    for _ in 0..6 {
        stage.gates.open("place").await;
    }
    delivered(&stage, &id).await;
    let state = stage.completed().await;
    let heard = said(&state, &late);
    assert!(
        heard.ends_with("states the result.)\n\nbe brief"),
        "{heard}"
    );
}

async fn waiting() {
    let stage = Stage::new(Setup::default()).await;
    let outer = json!([delegate(
        "Inner",
        json!([{"gate": "inner"}, {"say": "inner done"}])
    )]);
    stage.turn(json!([delegate("Outer", outer)])).await;
    stage.gates.arrived("inner").await;
    let outer = stage.row("Outer").await;
    let id = TurnItemId::new();
    stage.app.tell(&outer, &id, "still there?").await.unwrap();
    delivered(&stage, &id).await;
    stage.gates.open("inner").await;
    let state = stage.completed().await;
    let heard = said(&state, &outer);
    let message = heard.find("got: still there?").unwrap();
    let result = heard.find("Task: Inner\ninner done").unwrap();
    assert!(message < result, "{heard}");
}

async fn finished() {
    let stage = Stage::new(Setup::default()).await;
    stage
        .turn(json!([delegate("Quick", json!([])), {"gate": "parent"}]))
        .await;
    rows_in(&stage, TurnItemStatus::Completed, 1).await;
    let quick = stage.row("Quick").await;
    let error = stage
        .app
        .tell(&quick, &TurnItemId::new(), "one more thing")
        .await
        .unwrap_err();
    assert!(error.contains("no longer working"), "{error}");
    stage.gates.open("parent").await;
    stage.completed().await;
}

async fn thread() {
    let stage = Stage::new(Setup::default()).await;
    let work = json!([{"gate": "slow"}, {"say": "slow done"}]);
    stage
        .turn(json!([delegate("Slow", work), {"say": "waiting now"}]))
        .await;
    stage.gates.arrived("slow").await;
    let state = stage
        .app
        .wait(|state| replies(state).contains("waiting now"))
        .await;
    stage
        .app
        .runtime
        .steer_message(
            DispatchMessageInput {
                thread_id: stage.app.thread_id.clone(),
                message_id: MessageId::new(),
                text: "also check the docs".into(),
            },
            state.runs[0].id.clone(),
        )
        .await
        .unwrap();
    stage
        .app
        .wait(|state| replies(state).contains("got: also check the docs"))
        .await;
    stage.gates.open("slow").await;
    let state = stage.completed().await;
    let steered = state.runs[1].metadata["steered_into"].as_str();
    assert_eq!(
        steered,
        Some(state.runs[0].id.as_str()),
        "it joined the turn"
    );
    let replies = replies(&state);
    assert!(replies.contains("Task: Slow\nslow done"), "{replies}");
}

async fn asking(stage: &Stage) -> (TurnItemId, ThreadState) {
    stage
        .turn(json!([delegate("Careful", json!([{"ask": "run tests"}]))]))
        .await;
    let state = stage
        .app
        .wait(|state| !state.runtime_requests.is_empty())
        .await;
    let careful = row(&state, "Careful").unwrap().id.clone();
    let request = &state.runtime_requests[0];
    assert_eq!(request.parent_item_id.as_ref(), Some(&careful));
    assert!(request.resolved_at.is_none());
    (careful, state)
}

async fn approval(decision: PermissionDecision, chosen: &str) {
    let stage = Stage::new(Setup {
        mode: RuntimeMode::ApprovalRequired,
        ..Setup::default()
    })
    .await;
    let (careful, state) = asking(&stage).await;
    stage
        .app
        .runtime
        .resolve_permission(
            stage.app.thread_id.clone(),
            state.runtime_requests[0].id.clone(),
            decision,
        )
        .await
        .unwrap();
    let state = stage.completed().await;
    assert_eq!(said(&state, &careful), format!("run tests: {chosen}"));
}

async fn stopped_while_asking() {
    let stage = Stage::new(Setup {
        mode: RuntimeMode::ApprovalRequired,
        ..Setup::default()
    })
    .await;
    let (careful, _) = asking(&stage).await;
    stage.app.stop(&careful).await.unwrap();
    let state = stage.completed().await;
    let request = &state.runtime_requests[0];
    assert_eq!(request.decision, Some(PermissionDecision::Cancel));
    assert_eq!(
        row(&state, "Careful").unwrap().status,
        TurnItemStatus::Cancelled
    );
}

async fn access() {
    // Each level of access, and whether a command is run unasked at it.
    for (mode, unasked) in [
        (RuntimeMode::FullAccess, true),
        (RuntimeMode::AutoAcceptEdits, false),
        (RuntimeMode::ApprovalRequired, false),
    ] {
        let stage = Stage::new(Setup {
            mode: mode.clone(),
            ..Setup::default()
        })
        .await;
        let inner = json!([{"ask": "deep command"}]);
        stage
            .turn(json!([delegate(
                "Outer",
                json!([delegate("Inner", inner)])
            )]))
            .await;
        if !unasked {
            let state = stage
                .app
                .wait(|state| !state.runtime_requests.is_empty())
                .await;
            let inner = row(&state, "Inner").unwrap().id.clone();
            let request = &state.runtime_requests[0];
            assert_eq!(request.parent_item_id.as_ref(), Some(&inner), "{mode:?}");
            stage
                .app
                .runtime
                .resolve_permission(
                    stage.app.thread_id.clone(),
                    request.id.clone(),
                    PermissionDecision::Accept,
                )
                .await
                .unwrap();
        }
        let state = stage.completed().await;
        assert_eq!(state.runtime_requests.is_empty(), unasked, "{mode:?}");
        let inner = row(&state, "Inner").unwrap().id.clone();
        assert_eq!(said(&state, &inner), "deep command: yes", "{mode:?}");
    }
}
