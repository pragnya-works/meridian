//! Starting sub-agents and getting their results back.

use crate::delegating::{
    Setup, Stage, delegate, delegate_slow, replies, row, rows_in, said, script,
};
use crate::{Test, scenario};
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use serde_json::json;

pub const TESTS: &[Test] = &[
    ("a_sub_agent_reports_to_the_agent_that_started_it", || {
        scenario(reports())
    }),
    ("ten_sub_agents_work_six_at_a_time", || scenario(queued())),
    ("a_sub_agent_starts_its_own_and_those_no_further", || {
        scenario(nested())
    }),
    ("a_task_can_be_given_to_another_agent", || scenario(other())),
    ("an_agent_that_is_slow_to_start_holds_up_nobody", || {
        scenario(slow_start())
    }),
    ("a_later_turn_can_start_sub_agents_again", || {
        scenario(later_turn())
    }),
    ("a_result_read_early_is_not_sent_again", || {
        scenario(read_early())
    }),
    ("a_long_result_is_cut_to_what_an_agent_can_take", || {
        scenario(long_result())
    }),
    ("a_turn_without_sub_agents_runs_as_before", || {
        scenario(plain())
    }),
];

async fn reports() {
    let stage = Stage::new(Setup::default()).await;
    let work = json!([{"say": "alpha found nothing"}]);
    stage
        .turn(json!([delegate("Alpha", work.clone()), {"say": "launched"}]))
        .await;
    let state = stage.completed().await;

    let alpha = row(&state, "Alpha").unwrap();
    assert_eq!(alpha.status, TurnItemStatus::Completed);
    assert_eq!(alpha.kind, TurnItemKind::ToolCall);
    let payload = alpha.payload.as_ref().unwrap();
    assert_eq!(payload["rawInput"]["prompt"], script(work));
    assert_eq!(payload["agent"], "first");
    assert!(!alpha.stoppable() && !alpha.messageable());
    assert_eq!(said(&state, &alpha.id), "alpha found nothing");

    let replies = replies(&state);
    assert!(replies.contains("Started sub-agent t1"), "{replies}");
    assert!(replies.contains("launched"), "{replies}");
    assert!(
        replies.contains("<sub-agent id=\"t1\" status=\"completed\">"),
        "{replies}"
    );
    assert!(
        replies.contains("Task: Alpha\nalpha found nothing"),
        "{replies}"
    );
    assert_eq!(state.runs.len(), 1, "results are part of the same turn");
}

async fn queued() {
    let stage = Stage::new(Setup::default()).await;
    let mut steps: Vec<_> = (0..10)
        .map(|n| {
            let work = json!([{"gate": "place"}, {"say": format!("result {n}")}]);
            delegate(&format!("Task {n}"), work)
        })
        .collect();
    steps.push(json!({"say": "all started"}));
    stage.turn(json!(steps)).await;
    rows_in(&stage, TurnItemStatus::Streaming, 6).await;
    rows_in(&stage, TurnItemStatus::Pending, 4).await;
    stage.gates.held("place", 6).await;
    for _ in 0..10 {
        stage.gates.open("place").await;
    }
    let state = stage.completed().await;
    for n in 0..10 {
        let task = row(&state, &format!("Task {n}")).unwrap();
        assert_eq!(task.status, TurnItemStatus::Completed, "{n}");
        assert_eq!(said(&state, &task.id), format!("result {n}"));
    }
    let replies = replies(&state);
    for n in 0..10 {
        assert!(
            replies.contains(&format!("Task: Task {n}\nresult {n}")),
            "{replies}"
        );
    }
    let reports = replies
        .matches("These sub-agents of yours have finished")
        .count();
    assert_eq!(reports, 1, "results that arrive together go together");
}

async fn nested() {
    let stage = Stage::new(Setup::default()).await;
    let inner = json!([{"servers": true}, {"say": " the answer is 42"}]);
    let outer = json!([{"servers": true}, delegate("Inner", inner)]);
    stage.turn(json!([delegate("Outer", outer)])).await;
    let state = stage.completed().await;

    let outer = row(&state, "Outer").unwrap();
    let inner = row(&state, "Inner").unwrap();
    assert_eq!(inner.parent_item_id.as_ref(), Some(&outer.id));
    assert_eq!(inner.status, TurnItemStatus::Completed);
    let outer_said = said(&state, &outer.id);
    assert!(outer_said.contains("servers: 1"), "{outer_said}");
    assert!(outer_said.contains("the answer is 42"), "{outer_said}");
    let inner_said = said(&state, &inner.id);
    assert!(inner_said.contains("servers: 0"), "{inner_said}");
    let replies = replies(&state);
    assert!(replies.contains("the answer is 42"), "{replies}");
}

async fn other() {
    let stage = Stage::new(Setup::default()).await;
    let task = |agent: &str, title: &str| {
        let args = json!({"title": title, "agent": agent,
                          "task": script(json!([{"say": "hello"}]))});
        json!({"tool": "delegate_task", "args": args})
    };
    let steps = json!([
        {"tools": true},
        task("second", "Elsewhere"),
        task("replay", "Recording"),
        task("nobody", "Lost"),
    ]);
    stage.turn(steps).await;
    let state = stage.completed().await;

    let elsewhere = row(&state, "Elsewhere").unwrap();
    assert_eq!(elsewhere.payload.as_ref().unwrap()["agent"], "second");
    assert_eq!(said(&state, &elsewhere.id), "hello");
    assert!(row(&state, "Recording").is_none() && row(&state, "Lost").is_none());
    let replies = replies(&state);
    assert!(
        replies.contains(r#""enum":["first","second","slow"]"#),
        "{replies}"
    );
    for refused in ["replay", "nobody"] {
        let refusal = format!("delegate_task failed: There is no agent named `{refused}`.");
        assert!(replies.contains(&refusal), "{replies}");
    }
}

/// One agent name starts both, so the second cannot wait for the first.
async fn slow_start() {
    let stage = Stage::new(Setup::default()).await;
    stage
        .turn(json!([
            delegate_slow("One", json!([{"say": "one up"}])),
            delegate_slow("Two", json!([{"say": "two up"}])),
        ]))
        .await;
    stage.gates.held("starting", 2).await;
    stage.gates.open("starting").await;
    stage.gates.open("starting").await;
    let state = stage.completed().await;
    for (title, heard) in [("One", "one up"), ("Two", "two up")] {
        assert_eq!(said(&state, &row(&state, title).unwrap().id), heard);
    }
}

async fn later_turn() {
    let stage = Stage::new(Setup::default()).await;
    stage
        .turn(json!([delegate("First", json!([{"say": "one"}]))]))
        .await;
    stage.completed().await;
    stage
        .turn(json!([delegate("Second", json!([{"say": "two"}]))]))
        .await;
    let state = stage
        .app
        .wait(|state| state.runs.len() == 2 && state.runs[1].status.is_terminal())
        .await;
    assert_eq!(
        row(&state, "Second").unwrap().status,
        TurnItemStatus::Completed
    );
    let replies = replies(&state);
    assert_eq!(
        replies.matches("Started sub-agent t1").count(),
        2,
        "{replies}"
    );
    assert!(replies.contains("Task: Second\ntwo"), "{replies}");
}

async fn read_early() {
    let stage = Stage::new(Setup::default()).await;
    let status = json!({"tool": "task_status", "args": {"task_id": "t1"}});
    let cancel = json!({"tool": "cancel_task", "args": {"task_id": "t1"}});
    let unknown = json!({"tool": "task_status", "args": {"task_id": "t9"}});
    stage
        .turn(json!([
            delegate("Quick", json!([{"say": "done early"}])),
            {"gate": "parent"},
            status,
            cancel,
            unknown,
        ]))
        .await;
    rows_in(&stage, TurnItemStatus::Completed, 1).await;
    stage.gates.open("parent").await;
    let state = stage.completed().await;
    let replies = replies(&state);
    assert!(
        replies.contains("task_status: <sub-agent id=\"t1\""),
        "{replies}"
    );
    assert!(
        replies.contains("cancel_task: It is over already."),
        "{replies}"
    );
    assert!(
        replies.contains("You have no sub-agent with the task_id `t9`."),
        "{replies}"
    );
    assert!(!replies.contains("These sub-agents of yours"), "{replies}");
}

async fn long_result() {
    let stage = Stage::new(Setup::default()).await;
    // Three bytes each, so the cut falls inside one unless it minds them.
    let long = "€".repeat(9000);
    stage
        .turn(json!([delegate("Wordy", json!([{"say": long}]))]))
        .await;
    let state = stage.completed().await;
    let wordy = row(&state, "Wordy").unwrap();
    assert_eq!(
        said(&state, &wordy.id),
        long,
        "the timeline keeps all of it"
    );
    let replies = replies(&state);
    assert!(replies.contains("[The rest of the result was too long to include.]"));
    assert_eq!(replies.matches('€').count(), 16 * 1024 / 3);
}

async fn plain() {
    let stage = Stage::new(Setup::default()).await;
    stage.turn(json!([{"servers": true}, {"say": " hi"}])).await;
    let state = stage.completed().await;
    assert_eq!(replies(&state), "servers: 1 hi");
    assert!(state.turn_items.iter().all(|item| !item.launches_agent()));
}
