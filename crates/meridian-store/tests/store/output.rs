use super::{create_command, now};
use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{ThreadId, TurnItemId};
use meridian_store::Store;
use serde_json::{Value, json};

#[tokio::test]
async fn output_saved_twice_by_an_older_build_is_loaded_once_and_left_on_disk() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("state.sqlite");
    let store = Store::open(&database).await.unwrap();
    let thread_id = ThreadId::new();
    let create = create_command(thread_id.clone());
    let decision =
        meridian_core::orchestration::Orchestrator::decide(&Default::default(), &create, now())
            .unwrap();
    store.append_command(create, decision).await.unwrap();
    let text = "output line\n".repeat(400);
    let saved = TurnItem {
        id: TurnItemId::new(),
        thread_id: thread_id.clone(),
        run_id: None,
        parent_item_id: None,
        ordinal: 50,
        kind: TurnItemKind::ToolCall,
        status: TurnItemStatus::Completed,
        title: Some("Read files".into()),
        text: Some(text.clone()),
        payload: Some(json!({"kind": "execute", "rawOutput": {"message": text, "output": text}})),
        created_at: now(),
        updated_at: now(),
    };
    let row = serde_json::to_string(&saved).unwrap();
    let connection = rusqlite::Connection::open(&database).unwrap();
    connection
        .execute(
            "INSERT INTO projection_turn_items(item_id,thread_id,ordinal,kind,status,created_at,updated_at,payload_json)
             VALUES(?1,?2,50,'\"tool-call\"','\"completed\"',?3,?3,?4)",
            rusqlite::params![saved.id.as_str(), thread_id.as_str(), now().to_rfc3339(), row],
        )
        .unwrap();

    let state = store.load_thread(thread_id).await.unwrap();

    let loaded = state.turn_items.iter().find(|item| item.id == saved.id);
    let loaded = loaded.unwrap();
    assert_eq!(loaded.text.as_deref(), Some(text.as_str()));
    let raw = &loaded.payload.as_ref().unwrap()["rawOutput"];
    assert_eq!(*raw, json!({"message": Value::Null, "output": Value::Null}));
    let on_disk: String = connection
        .query_row(
            "SELECT payload_json FROM projection_turn_items WHERE item_id=?1",
            [saved.id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(on_disk, row);
}
