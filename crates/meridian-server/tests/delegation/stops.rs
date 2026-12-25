use crate::app::item;
use crate::delegating::{
    Gates, Setup, Stage, delegate, delegate_slow, replies, row, rows_in, runtime, said,
};
use crate::{Test, scenario};
use meridian_core::domain::{RunStatus, ThreadState, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use serde_json::{Value, json};

pub const TESTS: &[Test] = &[
    ("stopping_one_sub_agent_leaves_the_others_working", || {
        scenario(one())
    }),
    ("a_sub_agent_stopped_while_it_waits_never_starts", || {
        scenario(queued())
    }),
    ("stopping_a_sub_agent_stops_those_it_started", || {
        scenario(tree())
    }),
    ("a_sub_agents_own_helper_is_stopped_on_its_own", || {
        scenario(helper())
    }),
    ("an_agent_can_stop_its_own_sub_agent", || {
        scenario(by_agent())
    }),
    ("a_sub_agent_can_be_stopped_while_its_agent_starts", || {
        scenario(starting(true))
    }),
    ("an_agent_that_never_starts_is_killed_when_stopped", || {
        scenario(starting(false))
    }),
    ("stopping_the_turn_leaves_no_agent_running", || {
        scenario(turn(false))
    }),
    (
        "stopping_the_turn_while_its_agent_works_stops_them_too",
        || scenario(turn(true)),
    ),
    (
        "a_restart_leaves_no_sub_agent_running_or_shown_as_working",
        restart,
    ),
];

async fn three(stage: &Stage) {
    let held = |name: &str| {
        let work = json!([{"gate": name}, {"say": format!("{name} done")}]);
        delegate(name, work)
    };
    stage.turn(json!([held("a"), held("b"), held("c")])).await;
    for name in ["a", "b", "c"] {
        stage.gates.arrived(name).await;
    }
}

fn status(state: &ThreadState, title: &str) -> TurnItemStatus {
    row(state, title).unwrap().status.clone()
}

async fn one() {
    let stage = Stage::new(Setup::default()).await;
    three(&stage).await;
    let b = stage.row("b").await;
    stage.app.stop(&b).await.unwrap();
    stage.gates.abandoned("b").await;
    let state = rows_in(&stage, TurnItemStatus::Cancelled, 1).await;
    assert_eq!(status(&state, "a"), TurnItemStatus::Streaming);
    assert_eq!(status(&state, "c"), TurnItemStatus::Streaming);
    let again = stage.app.stop(&b).await.unwrap_err();
    assert!(again.contains("no longer working"), "{again}");
    stage.gates.open("a").await;
    stage.gates.open("c").await;
    let state = stage.completed().await;
    assert_eq!(status(&state, "a"), TurnItemStatus::Completed);
    assert_eq!(status(&state, "b"), TurnItemStatus::Cancelled);
    assert_eq!(status(&state, "c"), TurnItemStatus::Completed);
    let replies = replies(&state);
    let told = "<sub-agent id=\"t2\" status=\"stopped before it finished\">\nTask: b";
    assert!(replies.contains(told), "{replies}");
    assert!(replies.contains("Task: c\nc done"), "{replies}");
}

async fn queued() {
    let stage = Stage::new(Setup::default()).await;
    let steps: Vec<_> = (0..7)
        .map(|n| delegate(&format!("Task {n}"), json!([{"gate": "place"}])))
        .collect();
    stage.turn(json!(steps)).await;
    rows_in(&stage, TurnItemStatus::Streaming, 6).await;
    let state = rows_in(&stage, TurnItemStatus::Pending, 1).await;
    let mut rows = state.turn_items.iter().filter(|item| item.launches_agent());
    let waiting = rows.find(|row| row.status == TurnItemStatus::Pending);
    let waiting = waiting.unwrap().id.clone();
    stage.app.stop(&waiting).await.unwrap();
    rows_in(&stage, TurnItemStatus::Cancelled, 1).await;
    for _ in 0..6 {
        stage.gates.open("place").await;
    }
    let state = stage.completed().await;
    assert_eq!(item(&state, &waiting).status, TurnItemStatus::Cancelled);
    assert!(!stage.gates.anyone_at("place").await, "the stopped one ran");
    assert_eq!(said(&state, &waiting), "");
}

async fn tree() {
    let stage = Stage::new(Setup::default()).await;
    let child = json!([{"gate": "grandchild"}]);
    let parent = json!([delegate("Grandchild", child), {"gate": "child"}]);
    stage
        .turn(json!([
            delegate("Child", parent),
            delegate("Sibling", json!([{"gate": "sibling"}, {"say": "fine"}])),
        ]))
        .await;
    for name in ["grandchild", "child", "sibling"] {
        stage.gates.arrived(name).await;
    }
    let child = stage.row("Child").await;
    stage.app.stop(&child).await.unwrap();
    stage.gates.abandoned("child").await;
    stage.gates.abandoned("grandchild").await;
    let state = rows_in(&stage, TurnItemStatus::Cancelled, 2).await;
    assert_eq!(status(&state, "Sibling"), TurnItemStatus::Streaming);
    stage.gates.open("sibling").await;
    let state = stage.completed().await;
    assert_eq!(status(&state, "Grandchild"), TurnItemStatus::Cancelled);
    assert_eq!(status(&state, "Sibling"), TurnItemStatus::Completed);
    assert!(!row(&state, "Child").unwrap().stop_requested());
}

async fn helper() {
    let stage = Stage::new(Setup::default()).await;
    let work = json!([{"helper": "digger"}, {"say": "went on"}]);
    stage.turn(json!([delegate("Child", work)])).await;
    let shown = |state: &ThreadState| row(state, "digger").is_some_and(|row| row.stoppable());
    let state = stage.app.wait(shown).await;
    let digger = row(&state, "digger").unwrap();
    let child = row(&state, "Child").unwrap().id.clone();
    assert_eq!(digger.parent_item_id.as_ref(), Some(&child));
    let told = stage
        .app
        .tell(&digger.id, &TurnItemId::new(), "hi")
        .await
        .unwrap_err();
    assert!(told.contains("does not take messages"), "{told}");
    stage.app.stop(&digger.id).await.unwrap();
    let state = stage.completed().await;
    assert_eq!(status(&state, "digger"), TurnItemStatus::Cancelled);
    assert_eq!(status(&state, "Child"), TurnItemStatus::Completed);
    assert_eq!(said(&state, &child), "went on");
}

async fn by_agent() {
    let stage = Stage::new(Setup::default()).await;
    let cancel = json!({"tool": "cancel_task", "args": {"task_id": "t1"}});
    stage
        .turn(json!([
            delegate("Endless", json!([{"gate": "endless"}])),
            {"gate": "parent"},
            cancel,
        ]))
        .await;
    stage.gates.arrived("endless").await;
    stage.gates.open("parent").await;
    stage.gates.abandoned("endless").await;
    let state = stage.completed().await;
    assert_eq!(status(&state, "Endless"), TurnItemStatus::Cancelled);
    let replies = replies(&state);
    assert!(replies.contains("It is being stopped."), "{replies}");
    assert!(
        replies.contains("status=\"stopped before it finished\""),
        "{replies}"
    );
}

async fn starting(starts: bool) {
    let stage = Stage::new(Setup::default()).await;
    stage
        .turn(json!([delegate_slow("Slow", json!([{"gate": "work"}]))]))
        .await;
    stage.gates.arrived("starting").await;
    let slow = stage.row("Slow").await;
    stage.app.stop(&slow).await.unwrap();
    if starts {
        stage.gates.open("starting").await;
    }
    let state = stage.completed().await;
    assert_eq!(status(&state, "Slow"), TurnItemStatus::Cancelled);
    if !starts {
        stage.gates.abandoned("starting").await;
    }
}

async fn turn(agent_still_working: bool) {
    let stage = Stage::new(Setup::default()).await;
    let mut steps: Vec<Value> = (0..8)
        .map(|n| delegate(&format!("Task {n}"), json!([{"gate": "place"}])))
        .collect();
    if agent_still_working {
        steps.push(json!({"gate": "parent"}));
    }
    stage.turn(json!(steps)).await;
    if agent_still_working {
        stage.gates.arrived("parent").await;
    }
    rows_in(&stage, TurnItemStatus::Streaming, 6).await;
    let state = rows_in(&stage, TurnItemStatus::Pending, 2).await;
    stage.gates.held("place", 6).await;
    let run_id = state.runs[0].id.clone();
    stage
        .app
        .runtime
        .interrupt_run(stage.app.thread_id.clone(), run_id)
        .await
        .unwrap();
    for _ in 0..6 {
        stage.gates.abandoned("place").await;
    }
    let state = stage.done().await;
    assert_eq!(state.runs[0].status, RunStatus::Interrupted);
    for n in 0..8 {
        assert_eq!(
            status(&state, &format!("Task {n}")),
            TurnItemStatus::Cancelled
        );
    }
    assert!(!stage.gates.anyone_at("place").await, "a waiting one ran");

    stage
        .turn(json!([delegate("After", json!([{"say": "ok"}]))]))
        .await;
    let state = stage
        .app
        .wait(|state| state.runs.len() == 2 && state.runs[1].status.is_terminal())
        .await;
    assert_eq!(state.runs[1].status, RunStatus::Completed);
    assert_eq!(status(&state, "After"), TurnItemStatus::Completed);
}

fn restart() {
    let outside = tokio::runtime::Runtime::new().unwrap();
    let gates = outside.block_on(Gates::new());
    let app = tokio::runtime::Runtime::new().unwrap();
    let (data, thread_id, gates) = app.block_on(async {
        let stage = Stage::with(Setup::default(), gates).await;
        let nested = json!([delegate("Deeper", json!([{"gate": "deeper"}]))]);
        stage
            .turn(json!([delegate("Nested", nested), {"gate": "parent"}]))
            .await;
        rows_in(&stage, TurnItemStatus::Streaming, 2).await;
        (stage.app.data, stage.app.thread_id, stage.gates)
    });
    outside.block_on(async {
        gates.arrived("deeper").await;
        gates.arrived("parent").await;
    });
    app.shutdown_timeout(std::time::Duration::from_secs(5));
    outside.block_on(async {
        gates.abandoned("deeper").await;
        gates.abandoned("parent").await;
    });

    scenario(async {
        let runtime = runtime(data.path(), &gates.address, false).await;
        let mut events = runtime.subscribe_events();
        let state = loop {
            let state = runtime.load_thread(thread_id.clone()).await.unwrap();
            if state.runs.iter().all(|run| run.status.is_terminal()) {
                break state;
            }
            events.recv().await.unwrap();
        };
        assert_eq!(state.runs[0].status, RunStatus::Interrupted);
        for title in ["Nested", "Deeper"] {
            let row = row(&state, title).unwrap();
            assert_eq!(row.status, TurnItemStatus::Cancelled, "{title}");
            assert!(!row.stoppable() && !row.messageable(), "{title}");
        }
        assert!(state.turn_items.iter().all(|item| !item.status.is_open()));
    });
}
