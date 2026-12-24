//! A window showing one finished conversation.

use crate::support;
use egui_kittest::Harness;
use meridian_core::domain::{Run, RunStatus, TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{RunId, TurnItemId};
use meridian_ui::shell::Shell;
use meridian_ui::theme::Motion;
use serde_json::Value;

pub type Row<'a> = (TurnItemKind, Option<&'a str>, &'a str, Value);

pub fn chat(status: RunStatus, rows: &[Row<'_>]) -> Harness<'static, Shell> {
    let (shell, _, thread) = support::shell_with_thread("Reading");
    let mut shell = shell.with_motion(Motion::Reduced);
    let now = support::now();
    let run = RunId::new();
    let state = shell.model.thread.as_mut().unwrap();
    state.runs.push(Run {
        id: run.clone(),
        thread_id: thread.id.clone(),
        ordinal: 1,
        status,
        trigger_message_id: None,
        root_node_id: None,
        created_at: now,
        started_at: Some(now - chrono::TimeDelta::seconds(10)),
        completed_at: Some(now),
        error: None,
        metadata: Default::default(),
    });
    for (index, (kind, title, text, payload)) in rows.iter().enumerate() {
        state.turn_items.push(TurnItem {
            id: TurnItemId::new(),
            thread_id: thread.id.clone(),
            run_id: Some(run.clone()),
            parent_item_id: None,
            ordinal: index as u32 + 1,
            kind: kind.clone(),
            status: TurnItemStatus::Completed,
            title: title.map(str::to_owned),
            text: Some((*text).to_owned()),
            payload: Some(payload.clone()),
            created_at: now,
            updated_at: now,
        });
    }
    let mut harness = Harness::builder()
        // Real frame times, so double-clicks register and animations settle.
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(120)
        .with_size(egui::vec2(1280.0, 900.0))
        .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), shell);
    harness.run();
    harness
}
