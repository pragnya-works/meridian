use crate::delegating::{Setup, Stage, delegate, replies, row, rows_in, said};
use crate::line::{Access, Line};
use crate::{Test, scenario};
use meridian_core::domain::{ModelSelection, TurnItemStatus};
use meridian_server::UpdateThreadInput;
use serde_json::json;

pub const TESTS: &[Test] = &[
    ("a_finished_sub_agents_token_opens_nothing", || {
        scenario(finished())
    }),
    ("an_archived_threads_token_opens_nothing", || {
        scenario(archived())
    }),
    (
        "the_token_of_the_agent_a_thread_leaves_opens_nothing",
        || scenario(handed_over()),
    ),
];

async fn finished() {
    let stage = Stage::new(Setup::default()).await;
    stage
        .turn(json!([
            delegate("Child", json!([{"server": true}])),
            {"gate": "parent"},
        ]))
        .await;
    let state = rows_in(&stage, TurnItemStatus::Completed, 1).await;
    let child = Access::read(&said(&state, &row(&state, "Child").unwrap().id));
    assert!(!child.works().await);
    stage.gates.open("parent").await;
    stage.completed().await;
}

async fn between_turns(stage: &Stage) -> Access {
    let late = json!({"name": "delegate_task", "arguments": {"task": "late"}});
    stage.turn(json!([{"later": late}, {"server": true}])).await;
    let access = Access::read(&replies(&stage.completed().await));
    assert!(access.works().await);
    let mut line = Line::connect(&access.address, &access.token).await;
    let (failed, reason) = line.call("delegate_task", json!({"task": "now"})).await;
    assert!(failed && reason.contains("while Meridian is running your turn"));
    access
}

async fn archived() {
    let stage = Stage::new(Setup::default()).await;
    let access = between_turns(&stage).await;
    let thread_id = stage.app.thread_id.clone();
    stage
        .app
        .runtime
        .set_thread_archived(thread_id, true)
        .await
        .unwrap();
    stage.gates.abandoned("later").await;
    assert!(!access.works().await);
}

async fn handed_over() {
    let stage = Stage::new(Setup::default()).await;
    let first = between_turns(&stage).await;
    stage
        .app
        .runtime
        .update_thread(UpdateThreadInput {
            thread_id: stage.app.thread_id.clone(),
            title: None,
            model_selection: Some(ModelSelection {
                provider_instance_id: "second".into(),
                model: None,
                options: Default::default(),
            }),
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: None,
        })
        .await
        .unwrap();
    stage.gates.abandoned("later").await;
    assert!(!first.works().await);
}
