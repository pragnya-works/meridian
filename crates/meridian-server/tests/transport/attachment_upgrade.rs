#![expect(clippy::disallowed_methods)]

use meridian_core::domain::{
    Attachment, InteractionMode, ModelSelection, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{MessageInput, OrchestrationCommand, Orchestrator};
use meridian_provider::ProviderRegistry;
use meridian_server::Runtime;
use meridian_server::transport::{TransportConfig, serve};
use meridian_store::Store;
use sha2::{Digest, Sha256};
use std::path::Path;

const AS_AN_OLDER_BUILD_SAVED_THEM: &str = "
  CREATE TABLE message_attachments (
    message_id TEXT NOT NULL REFERENCES projection_messages(message_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    size INTEGER NOT NULL,
    content BLOB NOT NULL,
    PRIMARY KEY (message_id, ordinal)
  );
  INSERT INTO message_attachments SELECT message_id,ordinal,size,content
    FROM attachment_refs JOIN attachment_blobs USING(sha256);
  DROP TABLE attachment_refs;
  DROP TABLE attachment_blobs;";

async fn older_database(path: &Path, files: &[Vec<u8>]) -> MessageId {
    let store = Store::open(path).await.unwrap();
    let message_id = MessageId::new();
    let described = files.iter().map(|file| Attachment {
        name: "saved.bin".into(),
        media_type: "application/octet-stream".into(),
        size: file.len(),
        sha256: hex::encode(Sha256::digest(file)),
    });
    let create = OrchestrationCommand::ThreadCreate {
        command_id: CommandId::new(),
        thread_id: ThreadId::new(),
        project_id: ProjectId::new(),
        title: "Saved".into(),
        model_selection: ModelSelection {
            provider_instance_id: "gone".into(),
            model: None,
            options: Default::default(),
        },
        runtime_mode: RuntimeMode::FullAccess,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        initial_message: Some(MessageInput {
            message_id: message_id.clone(),
            text: "look".into(),
            attachments: described.collect(),
            output_schema: None,
        }),
    };
    let decision =
        Orchestrator::decide(&ThreadState::default(), &create, chrono::Utc::now()).unwrap();
    let append = store.append_command_with_files(create, decision, files.to_vec());
    append.await.unwrap();
    let sql = rusqlite::Connection::open(path).unwrap();
    sql.execute_batch(AS_AN_OLDER_BUILD_SAVED_THEM).unwrap();
    message_id
}

fn waiting(path: &Path) -> i64 {
    let sql = rusqlite::Connection::open(path).unwrap();
    let query = "SELECT COUNT(*) FROM sqlite_master WHERE name='message_attachments'";
    if sql
        .query_row(query, [], |row| row.get::<_, i64>(0))
        .unwrap()
        == 0
    {
        return 0;
    }
    let query = "SELECT COUNT(*) FROM message_attachments";
    sql.query_row(query, [], |row| row.get(0)).unwrap()
}

#[tokio::test]
async fn files_from_an_older_build_can_be_read_before_and_after_they_are_moved() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.sqlite");
    let files = (0..4u8)
        .map(|file| vec![file / 2; 300_000])
        .collect::<Vec<_>>();
    let message_id = older_database(&path, &files).await;
    assert_eq!(waiting(&path), 4);

    let store = Store::open(&path).await.unwrap();
    let owner = store.lock_runtime().unwrap();
    let refused = Runtime::new(store.clone(), ProviderRegistry::default()).await;
    assert!(refused.is_err_and(|error| error.is_already_running()));
    store.list_threads().await.unwrap();
    assert_eq!(
        waiting(&path),
        4,
        "only the owner of a database moves its files"
    );
    drop(owner);

    let sql = rusqlite::Connection::open(&path).unwrap();
    let held = "CREATE TRIGGER held BEFORE DELETE ON message_attachments
        BEGIN SELECT RAISE(ABORT,'held'); END;";
    sql.execute_batch(held).unwrap();
    assert_served(&store, &message_id, &files).await;
    assert_eq!(waiting(&path), 4, "every file was read from its old place");
    sql.execute_batch("DROP TRIGGER held").unwrap();
    assert_served(&store, &message_id, &files).await;
    assert_eq!(waiting(&path), 0, "moved without being asked");
    assert_served(&store, &message_id, &files).await;
    let kept: i64 = sql
        .query_row("SELECT COUNT(*) FROM attachment_blobs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(kept, 2);
}

async fn assert_served(store: &Store, message_id: &MessageId, files: &[Vec<u8>]) {
    let runtime = Runtime::new(store.clone(), ProviderRegistry::default());
    let config = TransportConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        auth_token: Some("token".into()),
    };
    let server = serve(runtime.await.unwrap(), config).await.unwrap();
    let address = server.local_addr();
    let http = reqwest::Client::new();
    let three_times = files.iter().enumerate().cycle().take(3 * files.len());
    for (index, file) in three_times {
        let url = format!("http://{address}/attachments?message_id={message_id}&index={index}");
        let response = http.get(url).bearer_auth("token").send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.bytes().await.unwrap().as_ref(), file);
    }
    server.shutdown().await.unwrap();
}
