//! End to end against the real OpenCode: its sub-agents are shown, written to
//! and stopped through the WebSocket API, with the database on disk. Only the
//! model is scripted.
//!
//! These need `opencode` 2.2.7 or newer on `PATH`:
//! `cargo test -p meridian-server --test opencode_sub_agents -- --ignored`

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
use opencode::{last_run, replies, row, said, stage};

use meridian_core::domain::{
    PermissionDecision, RunStatus, RuntimeMode, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::TurnItemId;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn ten_sub_agents_are_shown_messaged_and_stopped() {
    let stage = stage(RuntimeMode::FullAccess).await;
    let names = (0..10).map(|n| format!("part{n}")).collect::<Vec<_>>();
    let names = names.iter().map(String::as_str).collect::<Vec<_>>();
    let launch = names.iter().map(|name| format!("{name}:hold "));
    stage
        .say(&format!("LAUNCH {}", launch.collect::<String>()))
        .await;
    let rows = stage.working(&names).await;
    stage
        .app
        .wait(|state| replies(state) == ["Launched them."])
        .await;

    let message = TurnItemId::new();
    stage
        .app
        .tell(&rows[1], &message, "STEER use blue")
        .await
        .unwrap();
    let state = stage.ends_as(&message, TurnItemStatus::Completed).await;
    assert_eq!(
        item(&state, &message).parent_item_id.as_ref(),
        Some(&rows[1])
    );

    stage.app.stop(&rows[2]).await.unwrap();
    let state = stage.ends_as(&rows[2], TurnItemStatus::Cancelled).await;
    assert!(!item(&state, &rows[2]).stoppable());
    assert!(!item(&state, &rows[2]).messageable());
    let refused = stage
        .app
        .tell(&rows[2], &TurnItemId::new(), "too late")
        .await
        .unwrap_err();
    assert!(refused.contains("no longer working"), "{refused}");
    for (row, name) in rows
        .iter()
        .zip(&names)
        .filter(|(_, name)| **name != "part2")
    {
        assert_eq!(
            item(&state, row).status,
            TurnItemStatus::Streaming,
            "{name}"
        );
    }

    for name in names.iter().filter(|name| **name != "part2") {
        stage.model.release(name);
    }
    // The message reaches the sub-agent's model, and its reply its own row.
    let heard = |ask: &model::Ask| ask.users.iter().any(|text| text.contains("STEER use blue"));
    stage.model.asked("part1", heard).await;
    for (row, name) in rows
        .iter()
        .zip(&names)
        .filter(|(_, name)| **name != "part2")
    {
        let done = format!("DONE {name}");
        let state = stage
            .app
            .wait(|state| {
                said(state, row).contains(&done)
                    && item(state, row).status == TurnItemStatus::Completed
            })
            .await;
        assert_eq!(
            said(&state, row).contains("STEER use blue"),
            *name == "part1"
        );
    }

    // The parent hears of them after its prompt returned, and the turn waits.
    stage.model.asked(WAKE, |_| true).await;
    assert_eq!(last_run(&stage.app.load().await), RunStatus::Running);
    stage.model.release(WAKE);
    let state = stage.completes().await;
    let replies = replies(&state);
    assert_eq!(replies[0], "Launched them.", "{replies:?}");
    assert!(replies.len() > 1, "{replies:?}");
    assert!(replies[1..].iter().all(|reply| reply.contains("Noted.")));
    assert!(
        state
            .turn_items
            .iter()
            .all(|item| item.status != TurnItemStatus::Streaming)
    );
    stage.takes_another_turn().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn stopping_the_turn_stops_every_sub_agent_and_wakes_no_one() {
    let stage = stage(RuntimeMode::FullAccess).await;
    stage.say("LAUNCH a:hold b:hold c:nest").await;
    let rows = stage.working(&["a", "b", "c"]).await;
    let nested = stage.working(&["c-child"]).await;
    let state = stage.app.load().await;
    assert_eq!(
        item(&state, &nested[0]).parent_item_id.as_ref(),
        Some(&rows[2])
    );
    stage
        .app
        .wait(|state| replies(state) == ["Launched them."])
        .await;

    let run = stage.app.load().await.runs[0].id.clone();
    stage
        .app
        .runtime
        .interrupt_run(stage.app.thread_id.clone(), run)
        .await
        .unwrap();
    // The model holds any report the parent is woken with, so the turn ends
    // only if the parent is interrupted too.
    let state = stage.app.finished().await;
    assert_eq!(
        last_run(&state),
        RunStatus::Interrupted,
        "{:#?}",
        state.runs
    );
    for row in rows.iter().chain(&nested) {
        let row = item(&state, row);
        assert!(!row.status.is_open(), "{row:#?}");
        assert!(!row.stoppable() && !row.messageable(), "{row:#?}");
    }
    assert_eq!(replies(&state), ["Launched them."]);
    stage.takes_another_turn().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn stopping_one_stops_what_it_launched_and_nothing_else() {
    let stage = stage(RuntimeMode::FullAccess).await;
    stage.say("LAUNCH c:nest d:hold").await;
    let rows = stage.working(&["c", "d"]).await;
    let nested = stage.working(&["c-child"]).await;

    stage.app.stop(&rows[0]).await.unwrap();
    stage.ends_as(&nested[0], TurnItemStatus::Cancelled).await;
    let state = stage.ends_as(&rows[0], TurnItemStatus::Cancelled).await;
    assert_eq!(item(&state, &rows[1]).status, TurnItemStatus::Streaming);

    stage.model.release(WAKE);
    stage.model.release("d");
    let state = stage.completes().await;
    assert_eq!(item(&state, &rows[0]).status, TurnItemStatus::Cancelled);
    assert_eq!(item(&state, &nested[0]).status, TurnItemStatus::Cancelled);
    assert_eq!(item(&state, &rows[1]).status, TurnItemStatus::Completed);
    assert!(said(&state, &rows[1]).contains("DONE d"));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn a_failure_shows_under_its_sub_agent_and_the_rest_go_on() {
    let stage = stage(RuntimeMode::FullAccess).await;
    stage.model.release(WAKE);
    stage.say("LAUNCH x:fail y:hold").await;
    let rows = stage.working(&["y"]).await;
    let state = stage
        .app
        .wait(|state| row(state, "x").is_some_and(|x| x.status == TurnItemStatus::Failed))
        .await;
    let failed = row(&state, "x").unwrap().id.clone();
    let error = state
        .turn_items
        .iter()
        .find(|item| {
            item.kind == TurnItemKind::Error && item.parent_item_id.as_ref() == Some(&failed)
        })
        .expect("the reason is shown");
    assert!(
        error.text.as_deref().unwrap().contains("scripted failure"),
        "{error:#?}"
    );
    assert_eq!(item(&state, &rows[0]).status, TurnItemStatus::Streaming);

    stage.model.release("y");
    let state = stage.completes().await;
    assert_eq!(item(&state, &rows[0]).status, TurnItemStatus::Completed);
    assert_eq!(item(&state, &failed).status, TurnItemStatus::Failed);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn approvals_show_under_their_sub_agent_and_leave_with_it() {
    let stage = stage(RuntimeMode::ApprovalRequired).await;
    stage.model.release(WAKE);
    stage.say("LAUNCH s:shell t:shell").await;
    let rows = stage.working(&["s", "t"]).await;
    // OpenCode asks one at a time: the other request waits for the first.
    let state = stage.asks(1).await;
    let first = state.runtime_requests[0].clone();
    let (asking, waiting) = match first.parent_item_id.as_ref() == Some(&rows[0]) {
        true => (0, 1),
        false => (1, 0),
    };
    assert_eq!(first.parent_item_id.as_ref(), Some(&rows[asking]));

    stage.app.stop(&rows[asking]).await.unwrap();
    stage
        .ends_as(&rows[asking], TurnItemStatus::Cancelled)
        .await;
    // The first leaves with its sub-agent, and the queue moves on.
    let state = stage
        .app
        .wait(|state| {
            let mut requests = state.runtime_requests.iter();
            requests.any(|r| r.id != first.id && r.resolved_at.is_none())
        })
        .await;
    let withdrawn = state.runtime_requests.iter().find(|r| r.id == first.id);
    assert!(withdrawn.unwrap().resolved_at.is_some());
    let next = state.runtime_requests.iter().find(|r| r.id != first.id);
    let next = next.unwrap().clone();
    assert_eq!(next.parent_item_id.as_ref(), Some(&rows[waiting]));
    stage
        .app
        .runtime
        .resolve_permission(
            stage.app.thread_id.clone(),
            next.id,
            PermissionDecision::Accept,
        )
        .await
        .unwrap();
    stage.model.release("s");
    stage.model.release("t");
    let state = stage.completes().await;
    assert_eq!(
        item(&state, &rows[waiting]).status,
        TurnItemStatus::Completed
    );
    assert_eq!(state.runtime_requests.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn a_messaged_sub_agent_asks_for_approval_once() {
    let stage = stage(RuntimeMode::ApprovalRequired).await;
    stage.model.release(WAKE);
    stage.say("LAUNCH m:later").await;
    let rows = stage.working(&["m"]).await;
    let message = TurnItemId::new();
    stage
        .app
        .tell(&rows[0], &message, "STEER print it")
        .await
        .unwrap();
    stage.ends_as(&message, TurnItemStatus::Completed).await;

    stage.model.release("m");
    let state = stage.asks(1).await;
    let request = state.runtime_requests[0].clone();
    assert_eq!(request.parent_item_id.as_ref(), Some(&rows[0]));
    stage
        .app
        .runtime
        .resolve_permission(
            stage.app.thread_id.clone(),
            request.id,
            PermissionDecision::Accept,
        )
        .await
        .unwrap();
    let state = stage.completes().await;
    assert_eq!(
        state.runtime_requests.len(),
        1,
        "{:#?}",
        state.runtime_requests
    );
    assert!(said(&state, &rows[0]).contains("STEER print it"));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires OpenCode 2.2.7+ on PATH"]
async fn a_sub_agent_continued_in_a_later_turn_can_be_stopped_again() {
    let stage = stage(RuntimeMode::FullAccess).await;
    stage.model.release(WAKE);
    stage.say("LAUNCH p:hold").await;
    let rows = stage.working(&["p"]).await;
    stage.model.release("p");
    let state = stage.completes().await;
    let session =
        item(&state, &rows[0]).payload.as_ref().unwrap()["rawOutput"]["metadata"]["sessionID"]
            .as_str()
            .unwrap()
            .to_owned();

    stage.say(&format!("CONTINUE {session} p2")).await;
    let again = stage
        .app
        .wait(|state| {
            let later = row(state, "p").filter(|row| row.id != rows[0]);
            later.is_some_and(|row| row.status == TurnItemStatus::Streaming && row.stoppable())
        })
        .await;
    let again = row(&again, "p").unwrap().id.clone();
    stage.model.asked("p2", |_| true).await;
    stage.app.stop(&again).await.unwrap();
    stage.ends_as(&again, TurnItemStatus::Cancelled).await;
    let state = stage.completes().await;
    assert_eq!(item(&state, &rows[0]).status, TurnItemStatus::Completed);
}
