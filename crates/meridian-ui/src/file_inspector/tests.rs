use super::Inspector;
use crate::client::ClientUpdate;
use chrono::Utc;
use meridian_core::domain::{Run, RunStatus, TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{EventId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{DomainEvent, DomainEventKind};
use meridian_store::StoredEvent;

fn dirtied_by(thread: &ThreadId, kind: DomainEventKind) -> bool {
    let mut inspector = Inspector::default();
    inspector.open_changes(thread);
    inspector.dirty = false;
    inspector.observe(&ClientUpdate::Events(vec![StoredEvent {
        sequence: 1,
        event: DomainEvent {
            id: EventId::new(),
            thread_id: thread.clone(),
            run_id: None,
            occurred_at: Utc::now(),
            kind,
        },
    }]));
    inspector.dirty
}

#[test]
fn the_list_refreshes_when_a_turn_ends_or_states_its_folder() {
    let thread = ThreadId::new();
    let item = TurnItem {
        id: TurnItemId::new(),
        thread_id: thread.clone(),
        run_id: Some(RunId::new()),
        parent_item_id: None,
        ordinal: 1,
        kind: TurnItemKind::ToolCall,
        status: TurnItemStatus::Completed,
        title: None,
        text: None,
        payload: Some(serde_json::json!({"kind": "execute", "rawInput": {"workdir": "/x"}})),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    assert!(dirtied_by(
        &thread,
        DomainEventKind::TurnItemUpdated { item }
    ));
    let run = Run {
        id: RunId::new(),
        thread_id: thread.clone(),
        ordinal: 1,
        status: RunStatus::Completed,
        trigger_message_id: None,
        created_at: Utc::now(),
        started_at: None,
        completed_at: None,
        error: None,
        metadata: Default::default(),
        root_node_id: Default::default(),
    };
    assert!(dirtied_by(&thread, DomainEventKind::RunUpdated { run }));
}
