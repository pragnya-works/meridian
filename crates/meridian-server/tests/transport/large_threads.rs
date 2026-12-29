use super::{call, selection};
use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, RuntimeMode, ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{ProjectId, ThreadId, TurnItemId};
use meridian_provider::ProviderRegistry;
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use serde_json::{Value, json};
use std::path::Path;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::connect_async;

const OLDER_DESKTOP_FRAME_LIMIT: usize = 16 * 1024 * 1024;
const TOOL_CALLS: u32 = 400;

fn saved_by_an_older_build(database: &Path, thread_id: &ThreadId) -> usize {
    let mut connection = rusqlite::Connection::open(database).unwrap();
    let rows = connection.transaction().unwrap();
    let mut bytes = 0;
    for ordinal in 1..=TOOL_CALLS {
        let text = format!("{ordinal}\n{}", "output of a command\n".repeat(1_000));
        let item = TurnItem {
            id: TurnItemId::new(),
            thread_id: thread_id.clone(),
            run_id: None,
            parent_item_id: None,
            ordinal,
            kind: TurnItemKind::ToolCall,
            status: TurnItemStatus::Completed,
            title: Some(format!("Command {ordinal}")),
            text: Some(text.clone()),
            payload: Some(json!({
                "kind": "execute",
                "rawInput": {"command": "cat log"},
                "content": [{"type": "content", "content": {"type": "text", "text": text}}],
                "rawOutput": {"message": text, "output": text},
            })),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let row = serde_json::to_string(&item).unwrap();
        bytes += row.len();
        rows.execute(
            "INSERT INTO projection_turn_items(item_id,thread_id,ordinal,kind,status,created_at,updated_at,payload_json)
             VALUES(?1,?2,?3,'\"tool-call\"','\"completed\"',?4,?4,?5)",
            rusqlite::params![
                item.id.as_str(),
                thread_id.as_str(),
                ordinal,
                item.created_at.to_rfc3339(),
                row
            ],
        )
        .unwrap();
    }
    rows.commit().unwrap();
    bytes
}

#[tokio::test]
async fn an_older_desktop_can_open_a_thread_that_was_too_large_for_it() {
    timeout(Duration::from_secs(60), async {
        let data = tempfile::tempdir().unwrap();
        let database = data.path().join("state.sqlite");
        let store = Store::open(&database).await.unwrap();
        let runtime = Runtime::new(store, ProviderRegistry::default())
            .await
            .unwrap();
        let (project_id, thread_id) = (ProjectId::new(), ThreadId::new());
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Large".into(),
                workspace_root: data.path().display().to_string(),
            })
            .await
            .unwrap();
        runtime
            .create_thread(CreateThreadInput {
                project_id,
                thread_id: thread_id.clone(),
                title: "Large thread".into(),
                model_selection: selection(),
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: None,
            })
            .await
            .unwrap();
        let stored = saved_by_an_older_build(&database, &thread_id);
        assert!(stored > OLDER_DESKTOP_FRAME_LIMIT, "{stored} bytes");
        let server = serve(
            runtime,
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: None,
            },
        )
        .await
        .unwrap();
        let (mut socket, _) = connect_async(format!("ws://{}/ws", server.local_addr()))
            .await
            .unwrap();

        let params = json!({"thread_id": thread_id});
        let loaded = call(&mut socket, &mut vec![], "1", "thread.get", params).await;

        assert!(loaded.to_string().len() < OLDER_DESKTOP_FRAME_LIMIT);
        let state: ThreadState = serde_json::from_value(loaded).unwrap();
        assert_eq!(state.turn_items.len(), TOOL_CALLS as usize);
        for item in &state.turn_items {
            assert!(item.text.as_ref().unwrap().len() > 20_000);
            let payload = item.payload.as_ref().unwrap();
            assert_eq!(payload["rawOutput"]["output"], Value::Null);
            assert_eq!(payload["content"][0]["content"]["text"], Value::Null);
            assert_eq!(payload["rawInput"]["command"], "cat log");
        }
        server.shutdown().await.unwrap();
    })
    .await
    .expect("large thread deadline");
}
