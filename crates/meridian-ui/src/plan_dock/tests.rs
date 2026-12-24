use super::progress;
use chrono::{DateTime, TimeZone, Utc};
use meridian_core::domain::{Run, RunStatus, ThreadState, TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{RunId, ThreadId, TurnItemId};
use serde_json::json;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
}

fn run(status: RunStatus) -> Run {
    Run {
        id: RunId::new(),
        thread_id: ThreadId::new(),
        ordinal: 1,
        status,
        trigger_message_id: None,
        root_node_id: None,
        created_at: now(),
        started_at: Some(now()),
        completed_at: None,
        error: None,
        metadata: Default::default(),
    }
}

fn plan_item(run: &Run, statuses: &[&str], updated_at: DateTime<Utc>) -> TurnItem {
    TurnItem {
        id: TurnItemId::new(),
        thread_id: run.thread_id.clone(),
        run_id: Some(run.id.clone()),
        parent_item_id: None,
        ordinal: 1,
        kind: TurnItemKind::Plan,
        status: TurnItemStatus::Streaming,
        title: None,
        text: None,
        payload: Some(
            json!({"entries": statuses.iter().enumerate().map(|(index, status)| json!({"content": format!("Step {}", index + 1), "status": status})).collect::<Vec<_>>()}),
        ),
        created_at: now(),
        updated_at,
    }
}

#[test]
fn the_active_run_selects_its_newest_plan() {
    let active = run(RunStatus::Running);
    let mut older = run(RunStatus::Completed);
    older.thread_id = active.thread_id.clone();
    older.ordinal = 0;
    let mut superseded = plan_item(&active, &["completed", "in_progress"], now());
    let mut latest = plan_item(&active, &["completed", "in_progress", "pending"], now());
    superseded.ordinal = 1;
    latest.ordinal = 2;
    let latest_id = latest.id.clone();
    let state = ThreadState {
        runs: vec![active.clone(), older.clone()],
        turn_items: vec![
            plan_item(&older, &["in_progress", "pending"], now()),
            superseded,
            latest,
        ],
        ..ThreadState::default()
    };
    let plan = progress(&state, now()).unwrap();
    assert_eq!(plan.id, latest_id);
    assert_eq!(plan.done, 1);
    assert_eq!(plan.current, Some(1));
}

#[test]
fn an_incomplete_plan_without_an_active_run_is_not_pinned() {
    let mut active = run(RunStatus::Running);
    active.status = RunStatus::Cancelled;
    let state = ThreadState {
        runs: vec![active.clone()],
        turn_items: vec![plan_item(&active, &["completed", "in_progress"], now())],
        ..ThreadState::default()
    };
    assert!(progress(&state, now()).is_none());
}

#[test]
fn ending_the_run_does_not_pin_a_finished_plan_again() {
    let mut ended = run(RunStatus::Running);
    ended.status = RunStatus::Completed;
    let mut item = plan_item(&ended, &["completed", "completed"], now());
    item.status = TurnItemStatus::Completed;
    let state = ThreadState {
        runs: vec![ended],
        turn_items: vec![item],
        ..ThreadState::default()
    };
    assert!(progress(&state, now()).is_none());
}

#[test]
fn a_complete_plan_fades_then_leaves() {
    let active = run(RunStatus::Running);
    let completed_at = now() - chrono::TimeDelta::milliseconds(1_000);
    let state = ThreadState {
        runs: vec![active.clone()],
        turn_items: vec![plan_item(
            &active,
            &["completed", "completed"],
            completed_at,
        )],
        ..ThreadState::default()
    };
    assert_eq!(progress(&state, now()).unwrap().completion_alpha, Some(1.0));
    let fading = now() + chrono::TimeDelta::milliseconds(300);
    assert!(progress(&state, fading).unwrap().completion_alpha.unwrap() < 1.0);
    let gone = now() + chrono::TimeDelta::milliseconds(600);
    assert!(progress(&state, gone).is_none());
}
