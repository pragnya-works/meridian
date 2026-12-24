//! End to end against the real OpenCode: what happens to the turn around its
//! sub-agents, when the user writes, stops or deletes while they work.
//!
//! These need `opencode` 2.2.7 or newer on `PATH`:
//! `cargo test -p meridian-server --test opencode_sub_agent_turns -- --ignored`

#![cfg(unix)]

#[path = "support/app.rs"]
mod app;
#[path = "support/sub_agent_model.rs"]
mod model;
#[path = "support/opencode.rs"]
mod opencode;
#[path = "support/single.rs"]
mod single;

use app::item;
use model::WAKE;
use opencode::{Stage, last_run, replies, said, stage};

use meridian_core::domain::{RunStatus, RuntimeMode, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use serde_json::json;

/// Writes in the chat while the turn runs, and hands the message to it.
async fn steer(stage: &Stage, text: &str) {
    let running = stage.app.load().await.runs[0].id.clone();
    stage.say(text).await;
    let state = stage.app.wait(|state| state.runs.len() == 2).await;
    let params = json!({"thread_id": stage.app.thread_id, "run_id": state.runs[1].id,
                        "target_run_id": running});
    stage.app.call("run.steer-queued", params).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn the_user_writes_to_the_parent_while_it_waits() {
    let stage = stage(RuntimeMode::FullAccess).await;
    stage.model.release(WAKE);
    stage.say("LAUNCH a:hold b:hold").await;
    let rows = stage.working(&["a", "b"]).await;
    stage
        .app
        .wait(|state| replies(state) == ["Launched them."])
        .await;

    steer(&stage, "How is it going?").await;
    stage
        .app
        .wait(|state| replies(state) == ["Launched them.", "OK."])
        .await;
    let state = stage.app.load().await;
    assert_eq!(state.runs[0].status, RunStatus::Running);
    for row in &rows {
        assert_eq!(item(&state, row).status, TurnItemStatus::Streaming);
    }

    stage.model.release("a");
    stage.model.release("b");
    let state = stage.app.finished().await;
    assert_eq!(
        state.runs[0].status,
        RunStatus::Completed,
        "{:#?}",
        state.runs
    );
    for (row, name) in rows.iter().zip(["a", "b"]) {
        assert!(said(&state, row).contains(&format!("DONE {name}")));
    }
    assert!(replies(&state).last().unwrap().contains("Noted."));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn the_user_writes_while_the_parent_reads_a_report() {
    let stage = stage(RuntimeMode::FullAccess).await;
    stage.say("LAUNCH a:hold b:hold").await;
    let rows = stage.working(&["a", "b"]).await;
    stage
        .app
        .wait(|state| replies(state) == ["Launched them."])
        .await;
    stage.model.release("a");
    stage.model.asked(WAKE, |_| true).await;

    steer(&stage, "STEER and also check the logs").await;
    stage.model.release(WAKE);
    let heard = |ask: &model::Ask| {
        let mut users = ask.users.iter();
        users.any(|text| text.contains("also check the logs"))
    };
    stage.model.asked("parent", heard).await;
    stage.model.release("b");
    let state = stage.app.finished().await;
    assert_eq!(
        state.runs[0].status,
        RunStatus::Completed,
        "{:#?}",
        state.runs
    );
    assert_eq!(item(&state, &rows[1]).status, TurnItemStatus::Completed);
    assert!(said(&state, &rows[1]).contains("DONE b"));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn the_turn_is_stopped_while_the_parent_reads_a_report() {
    let stage = stage(RuntimeMode::FullAccess).await;
    stage.say("LAUNCH a:hold b:hold").await;
    let rows = stage.working(&["a", "b"]).await;
    stage.model.release("a");
    // The report is held, so the parent is mid-reply when the user stops.
    stage.model.asked(WAKE, |_| true).await;

    let run = stage.app.load().await.runs[0].id.clone();
    let runtime = &stage.app.runtime;
    runtime
        .interrupt_run(stage.app.thread_id.clone(), run)
        .await
        .unwrap();
    let state = stage.app.finished().await;
    assert_eq!(
        last_run(&state),
        RunStatus::Interrupted,
        "{:#?}",
        state.runs
    );
    assert_eq!(item(&state, &rows[0]).status, TurnItemStatus::Completed);
    assert_eq!(item(&state, &rows[1]).status, TurnItemStatus::Cancelled);
    stage.takes_another_turn().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn the_turn_is_stopped_while_a_sub_agent_waits_for_approval() {
    let stage = stage(RuntimeMode::ApprovalRequired).await;
    stage.say("LAUNCH s:shell t:hold").await;
    let rows = stage.working(&["s", "t"]).await;
    stage.asks(1).await;

    let run = stage.app.load().await.runs[0].id.clone();
    let runtime = &stage.app.runtime;
    runtime
        .interrupt_run(stage.app.thread_id.clone(), run)
        .await
        .unwrap();
    let state = stage.app.finished().await;
    assert_eq!(
        last_run(&state),
        RunStatus::Interrupted,
        "{:#?}",
        state.runs
    );
    assert!(
        state
            .runtime_requests
            .iter()
            .all(|r| r.resolved_at.is_some())
    );
    for row in &rows {
        assert_eq!(item(&state, row).status, TurnItemStatus::Cancelled);
    }
    stage.takes_another_turn().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn all_ten_are_written_to_and_stopped_at_once() {
    let stage = stage(RuntimeMode::FullAccess).await;
    stage.model.release(WAKE);
    let names = (0..10).map(|n| format!("w{n}")).collect::<Vec<_>>();
    let names = names.iter().map(String::as_str).collect::<Vec<_>>();
    let launch = names.iter().map(|name| format!("{name}:hold "));
    stage
        .say(&format!("LAUNCH {}", launch.collect::<String>()))
        .await;
    let rows = stage.working(&names).await;

    let sent = rows.iter().map(|_| TurnItemId::new()).collect::<Vec<_>>();
    let tells = rows
        .iter()
        .zip(&sent)
        .map(|(row, id)| stage.app.tell(row, id, "STEER report back"));
    for told in futures_util::future::join_all(tells).await {
        told.unwrap();
    }
    stage
        .app
        .wait(|state| {
            let mut sent = sent.iter();
            sent.all(|id| item(state, id).status == TurnItemStatus::Completed)
        })
        .await;

    let stops = rows.iter().map(|row| stage.app.stop(row));
    for stopped in futures_util::future::join_all(stops).await {
        stopped.unwrap();
    }
    let state = stage.app.finished().await;
    assert_eq!(last_run(&state), RunStatus::Completed, "{:#?}", state.runs);
    for row in &rows {
        assert_eq!(item(&state, row).status, TurnItemStatus::Cancelled);
    }
    stage.takes_another_turn().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn a_second_stop_and_a_message_to_the_stopped_change_nothing() {
    let stage = stage(RuntimeMode::FullAccess).await;
    stage.model.release(WAKE);
    stage.say("LAUNCH a:hold b:hold").await;
    let rows = stage.working(&["a", "b"]).await;
    let (first, second) = tokio::join!(stage.app.stop(&rows[0]), stage.app.stop(&rows[0]));
    first.unwrap();
    second.unwrap();
    stage.ends_as(&rows[0], TurnItemStatus::Cancelled).await;
    let late = stage.app.stop(&rows[0]).await.unwrap_err();
    assert!(late.contains("no longer working"), "{late}");
    let late = stage
        .app
        .tell(&rows[0], &TurnItemId::new(), "hello?")
        .await
        .unwrap_err();
    assert!(late.contains("no longer working"), "{late}");
    stage.model.release("b");
    let state = stage.app.finished().await;
    assert_eq!(last_run(&state), RunStatus::Completed, "{:#?}", state.runs);
    assert_eq!(item(&state, &rows[1]).status, TurnItemStatus::Completed);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn a_finished_sub_agent_that_is_continued_works_again_under_its_row() {
    let stage = stage(RuntimeMode::FullAccess).await;
    stage.model.release(WAKE);
    stage.say("LAUNCH p:hold q:hold").await;
    let rows = stage.working(&["p", "q"]).await;
    stage.model.release("p");
    let state = stage.ends_as(&rows[0], TurnItemStatus::Completed).await;
    let session =
        item(&state, &rows[0]).payload.as_ref().unwrap()["rawOutput"]["metadata"]["sessionID"]
            .as_str()
            .unwrap()
            .to_owned();

    steer(&stage, &format!("CONTINUE {session} p2")).await;
    stage.model.asked("p2", |_| true).await;
    let state = stage.ends_as(&rows[0], TurnItemStatus::Streaming).await;
    assert!(item(&state, &rows[0]).stoppable());
    assert!(item(&state, &rows[0]).messageable());
    stage.app.stop(&rows[0]).await.unwrap();
    stage.ends_as(&rows[0], TurnItemStatus::Cancelled).await;

    stage.model.release("q");
    let state = stage.app.finished().await;
    assert_eq!(
        state.runs[0].status,
        RunStatus::Completed,
        "{:#?}",
        state.runs
    );
    assert_eq!(item(&state, &rows[1]).status, TurnItemStatus::Completed);
}
