#![expect(clippy::disallowed_methods)]

#[path = "attachments/upgrade.rs"]
mod upgrade;

use chrono::{TimeZone, Utc};
use meridian_core::domain::{
    Attachment, InteractionMode, ModelSelection, Project, RuntimeMode, ThreadState,
};
use meridian_core::ids::{CommandId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{MessageInput, OrchestrationCommand, Orchestrator};
use meridian_store::{AppendOutcome, Store, StoreError};
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

const LIMIT: i64 = 1024 * 1024 * 1024;

struct Saved {
    _directory: tempfile::TempDir,
    database: PathBuf,
    store: Store,
    project: ProjectId,
}

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

fn described(name: &str, bytes: &[u8]) -> Attachment {
    Attachment {
        name: name.into(),
        media_type: "application/octet-stream".into(),
        size: bytes.len(),
        sha256: hex::encode(Sha256::digest(bytes)),
    }
}

impl Saved {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.sqlite");
        let store = Store::open(&database).await.unwrap();
        Self {
            _directory: directory,
            database,
            store,
            project: ProjectId::new(),
        }
    }

    async fn reopen(self) -> Self {
        let store = Store::open(&self.database).await.unwrap();
        Self { store, ..self }
    }

    fn sql(&self) -> Connection {
        Connection::open(&self.database).unwrap()
    }

    fn count(&self, table: &str) -> i64 {
        let tables = [
            ("blobs", "SELECT COUNT(*) FROM attachment_blobs"),
            ("refs", "SELECT COUNT(*) FROM attachment_refs"),
            ("old", "SELECT COUNT(*) FROM message_attachments"),
            ("messages", "SELECT COUNT(*) FROM projection_messages"),
        ];
        let (_, query) = tables.iter().find(|(name, _)| *name == table).unwrap();
        self.sql().query_row(query, [], |row| row.get(0)).unwrap()
    }

    fn create(&self, attachments: Vec<Attachment>) -> (MessageId, OrchestrationCommand) {
        let message_id = MessageId::new();
        let command = OrchestrationCommand::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: ThreadId::new(),
            project_id: self.project.clone(),
            title: "Thread".into(),
            model_selection: ModelSelection {
                provider_instance_id: "replay".into(),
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
                attachments,
                output_schema: None,
            }),
        };
        (message_id, command)
    }

    async fn submit(
        &self,
        command: OrchestrationCommand,
        files: &[&[u8]],
    ) -> Result<AppendOutcome, StoreError> {
        let state = self.store.load_thread(command.thread_id().clone());
        let decision = Orchestrator::decide(&state.await.unwrap(), &command, now()).unwrap();
        let files = files.iter().map(|file| file.to_vec()).collect();
        self.store
            .append_command_with_files(command, decision, files)
            .await
    }

    async fn try_send(&self, files: &[&[u8]]) -> Result<(ThreadId, MessageId), StoreError> {
        let attachments = files.iter().map(|file| described("a.bin", file)).collect();
        let (message_id, command) = self.create(attachments);
        let thread_id = command.thread_id().clone();
        self.submit(command, files).await?;
        Ok((thread_id, message_id))
    }

    async fn send(&self, files: &[&[u8]]) -> (ThreadId, MessageId) {
        self.try_send(files).await.unwrap()
    }

    async fn read(&self, message_id: &MessageId, index: usize) -> Option<Vec<u8>> {
        let found = self.store.find_attachment_bytes(message_id.clone(), index);
        found.await.unwrap()
    }

    async fn delete(&self, thread_id: &ThreadId) {
        let run_id = self
            .store
            .load_thread(thread_id.clone())
            .await
            .unwrap()
            .runs[0]
            .id
            .clone();
        for command in [
            OrchestrationCommand::RunCancelQueued {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id,
            },
            OrchestrationCommand::ThreadArchive {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                archived: true,
            },
            OrchestrationCommand::ThreadDelete {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                archived_before: None,
            },
        ] {
            self.submit(command, &[]).await.unwrap();
        }
    }
}

#[tokio::test]
async fn the_same_bytes_are_stored_once_wherever_they_are_attached() {
    let saved = Saved::new().await;
    let (_, first) = saved.send(&[b"same", b"same"]).await;
    let (_, second) = saved.send(&[b"same", b"some"]).await;
    assert_eq!((saved.count("blobs"), saved.count("refs")), (2, 4));
    for (message, index, expected) in [
        (&first, 0, b"same"),
        (&first, 1, b"same"),
        (&second, 0, b"same"),
        (&second, 1, b"some"),
    ] {
        assert_eq!(saved.read(message, index).await.unwrap(), expected);
    }
    assert_eq!(saved.read(&first, 2).await, None);
    let (_, empty) = saved.send(&[b""]).await;
    assert_eq!(saved.read(&empty, 0).await.unwrap(), b"");
}

#[tokio::test]
async fn a_file_goes_with_the_last_message_that_uses_it() {
    let saved = Saved::new().await;
    let (first, _) = saved.send(&[b"shared", b"alone"]).await;
    let (second, kept) = saved.send(&[b"shared"]).await;
    saved.delete(&first).await;
    assert_eq!((saved.count("blobs"), saved.count("refs")), (1, 1));
    assert_eq!(saved.read(&kept, 0).await.unwrap(), b"shared");
    saved.delete(&second).await;
    assert_eq!((saved.count("blobs"), saved.count("refs")), (0, 0));
}

#[tokio::test]
async fn deleting_a_project_keeps_files_another_project_uses() {
    let mut saved = Saved::new().await;
    let doomed = saved.project.clone();
    let project = Project {
        id: doomed.clone(),
        title: "Doomed".into(),
        workspace_root: "/tmp/doomed".into(),
        created_at: now(),
        updated_at: now(),
        archived_at: None,
    };
    saved.store.upsert_project(project).await.unwrap();
    let mut deletions = Vec::new();
    for files in [&[b"shared".as_slice(), b"alone"][..], &[b"shared"]] {
        let (thread_id, _) = saved.send(files).await;
        let state = saved.store.load_thread(thread_id.clone()).await.unwrap();
        let cancel = OrchestrationCommand::RunCancelQueued {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: state.runs[0].id.clone(),
        };
        saved.submit(cancel, &[]).await.unwrap();
        let state: ThreadState = saved.store.load_thread(thread_id.clone()).await.unwrap();
        let delete = OrchestrationCommand::ProjectThreadDelete {
            command_id: CommandId::new(),
            thread_id,
            project_id: doomed.clone(),
        };
        let decision = Orchestrator::decide(&state, &delete, now()).unwrap();
        deletions.push((delete, decision));
    }
    saved.project = ProjectId::new();
    let (_, kept) = saved.send(&[b"shared"]).await;
    let deleted = saved.store.delete_project(doomed, deletions).await.unwrap();
    assert!(deleted.is_some());
    assert_eq!((saved.count("blobs"), saved.count("refs")), (1, 1));
    assert_eq!(saved.read(&kept, 0).await.unwrap(), b"shared");
}

fn pretend_size(saved: &Saved, bytes: &[u8], size: i64) {
    let sql = saved.sql();
    sql.execute_batch("PRAGMA ignore_check_constraints=ON")
        .unwrap();
    let hash = described("", bytes).sha256;
    let changed = sql
        .execute(
            "UPDATE attachment_blobs SET size=?1 WHERE sha256=?2",
            rusqlite::params![size, hash],
        )
        .unwrap();
    assert_eq!(changed, 1);
}

#[tokio::test]
async fn the_limit_counts_each_file_once_to_the_byte() {
    let saved = Saved::new().await;
    let (_, filler) = saved.send(&[b"filler"]).await;
    pretend_size(&saved, b"filler", LIMIT - 3);
    let refused = saved.try_send(&[b"four"]).await.unwrap_err();
    assert!(matches!(refused, StoreError::AttachmentQuota));
    let counts = (saved.count("blobs"), saved.count("refs"));
    assert_eq!(counts, (1, 1), "a refused message leaves nothing behind");
    assert_eq!(saved.count("messages"), 1);

    saved.send(&[b"ab"]).await;
    saved.send(&[b"c"]).await;
    assert_eq!(saved.count("blobs"), 3, "exactly full is allowed");
    let refused = saved.try_send(&[b"d"]).await.unwrap_err();
    assert!(matches!(refused, StoreError::AttachmentQuota));
    let (_, again) = saved.send(&[b"ab", b"filler"]).await;
    assert_eq!(saved.count("blobs"), 3, "what is stored costs nothing more");
    assert_eq!(saved.read(&again, 1).await, saved.read(&filler, 0).await);
}

#[tokio::test]
async fn files_that_do_not_match_their_description_are_refused() {
    let saved = Saved::new().await;
    let honest = described("a.bin", b"abc");
    let mut wrong_hash = honest.clone();
    wrong_hash.sha256 = described("", b"abd").sha256;
    let mut wrong_size = honest.clone();
    wrong_size.size = 4;
    for (attachments, files) in [
        (vec![wrong_hash], &[b"abc".as_slice()][..]),
        (vec![wrong_size], &[b"abc"]),
        (vec![honest.clone()], &[]),
        (vec![honest.clone()], &[b"abc", b"abc"]),
        (vec![], &[b"abc"]),
    ] {
        let (_, command) = saved.create(attachments);
        let refused = saved.submit(command, files).await.unwrap_err();
        assert!(matches!(refused, StoreError::InvalidAttachments));
    }
    let left = (saved.count("blobs"), saved.count("refs"));
    assert_eq!((left, saved.count("messages")), ((0, 0), 0));

    let (_, command) = saved.create(vec![honest]);
    let state = ThreadState::default();
    let decision = Orchestrator::decide(&state, &command, now()).unwrap();
    for duplicate in [false, true] {
        let files = vec![b"abc".to_vec()];
        let append =
            saved
                .store
                .append_command_with_files(command.clone(), decision.clone(), files);
        assert_eq!(append.await.unwrap().duplicate, duplicate);
        assert_eq!((saved.count("blobs"), saved.count("refs")), (1, 1));
    }
}

#[tokio::test]
async fn attaching_a_file_again_repairs_its_damaged_copy() {
    let saved = Saved::new().await;
    let (_, first) = saved.send(&[b"intact"]).await;
    let damage = "UPDATE attachment_blobs SET content=CAST('broken' AS BLOB)";
    saved.sql().execute(damage, []).unwrap();
    assert_eq!(saved.read(&first, 0).await.unwrap(), b"broken");
    saved.send(&[b"intact"]).await;
    assert_eq!(saved.read(&first, 0).await.unwrap(), b"intact");
}

#[tokio::test]
async fn checking_the_limit_never_reads_the_files() {
    let saved = Saved::new().await;
    let query = "EXPLAIN QUERY PLAN SELECT COALESCE(SUM(size),0) FROM attachment_blobs";
    let plan: String = saved.sql().query_row(query, [], |row| row.get(3)).unwrap();
    assert!(plan.contains("COVERING INDEX"), "{plan}");
}
