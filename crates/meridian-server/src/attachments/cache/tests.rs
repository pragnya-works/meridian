use super::*;
use meridian_core::domain::{Attachment, InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{CommandId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    EffectIntent, MessageInput, OrchestrationCommand, Orchestrator,
};
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

struct Desk {
    directory: tempfile::TempDir,
    store: Store,
    cache: AttachmentCache,
}

impl Desk {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.sqlite");
        let cache = AttachmentCache::new(Some(directory.path().join("cache"))).unwrap();
        Self {
            store: Store::open(database).await.unwrap(),
            directory,
            cache,
        }
    }

    async fn submit(
        &self,
        command: OrchestrationCommand,
        files: Vec<Vec<u8>>,
    ) -> Vec<EffectIntent> {
        let state = self.store.load_thread(command.thread_id().clone());
        let state = state.await.unwrap();
        let decision = Orchestrator::decide(&state, &command, chrono::Utc::now()).unwrap();
        let effects = decision.effects.clone();
        let append = self
            .store
            .append_command_with_files(command, decision, files);
        append.await.unwrap();
        effects
    }

    async fn send(&self, name: &str, data: &[u8]) -> Message {
        let thread_id = ThreadId::new();
        let create = OrchestrationCommand::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            project_id: ProjectId::new(),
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
                message_id: MessageId::new(),
                text: "look".into(),
                attachments: vec![Attachment {
                    name: name.into(),
                    media_type: "text/plain".into(),
                    size: data.len(),
                    sha256: hex::encode(Sha256::digest(data)),
                }],
                output_schema: None,
            }),
        };
        self.submit(create, vec![data.to_vec()]).await;
        let state = self.store.load_thread(thread_id).await.unwrap();
        state.messages[0].clone()
    }

    async fn delete(&self, message: &Message) -> (Vec<MessageId>, BTreeSet<String>) {
        let thread_id = message.thread_id.clone();
        let run_id = self
            .store
            .load_thread(thread_id.clone())
            .await
            .unwrap()
            .runs[0]
            .id
            .clone();
        let mut last = vec![];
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
                thread_id,
                archived_before: None,
            },
        ] {
            last = self.submit(command, vec![]).await;
        }
        let Some(EffectIntent::DeleteThreadFiles {
            attachment_message_ids,
            attachment_hashes,
            ..
        }) = last.pop()
        else {
            panic!("deleting a thread cleans up its files");
        };
        (attachment_message_ids, attachment_hashes)
    }

    async fn forget(&self, message: &Message) {
        let (ids, hashes) = self.delete(message).await;
        self.cache.forget(&self.store, &ids, hashes).await.unwrap();
    }

    async fn given(&self, message: &Message) -> PathBuf {
        let given = self.cache.materialize(&self.store, message).await.unwrap();
        given[0].path.clone()
    }

    fn files(&self) -> usize {
        fs::read_dir(self.directory.path().join("cache"))
            .unwrap()
            .count()
    }
}

fn blocked<T>(future: std::pin::Pin<&mut impl Future<Output = T>>) -> bool {
    let mut context = Context::from_waker(Waker::noop());
    matches!(future.poll(&mut context), Poll::Pending)
}

#[tokio::test]
async fn threads_share_a_file_until_the_last_one_goes() {
    let desk = Desk::new().await;
    let (first, second) = (
        desk.send("a.txt", b"same").await,
        desk.send("b.txt", b"same").await,
    );
    let other = desk.send("c.md", b"same").await;
    let path = desk.given(&first).await;
    assert_eq!(desk.given(&second).await, path);
    let markdown = desk.given(&other).await;
    assert_ne!(markdown, path, "the ending tells an agent what the file is");
    desk.forget(&first).await;
    desk.forget(&other).await;
    assert_eq!(fs::read(&path).unwrap(), b"same");
    assert_eq!(fs::read(&markdown).unwrap(), b"same");
    desk.forget(&second).await;
    assert_eq!(desk.files(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn a_file_is_reused_only_while_it_is_untouched() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let desk = Desk::new().await;
    let message = desk.send("a.txt", b"original").await;
    let path = desk.given(&message).await;
    let written = fs::metadata(&path).unwrap();
    assert_eq!(written.permissions().mode() & 0o777, 0o400);
    assert_eq!(desk.given(&message).await, path);
    assert_eq!(fs::metadata(&path).unwrap().ino(), written.ino());

    let outside = desk.directory.path().join("outside");
    fs::write(&outside, b"original").unwrap();
    let disguised = |data: &[u8]| {
        fs::write(&path, data).unwrap();
        fs::set_permissions(&path, written.permissions()).unwrap();
    };
    let tamper: [&dyn Fn(); 5] = [
        &|| disguised(b"changed!"),
        &|| disguised(b"cut"),
        &|| symlink(&outside, &path).unwrap(),
        &|| fs::write(&path, b"original").unwrap(),
        &|| {},
    ];
    for change in tamper {
        fs::remove_file(&path).unwrap();
        change();
        assert_eq!(desk.given(&message).await, path);
        let found = fs::symlink_metadata(&path).unwrap();
        assert!(found.is_file());
        assert_eq!(found.permissions().mode() & 0o777, 0o400);
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }
    assert_eq!(fs::read(&outside).unwrap(), b"original");
    assert_eq!(desk.files(), 1);
}

#[tokio::test]
async fn a_file_just_given_to_a_turn_is_never_taken_away() {
    let desk = Desk::new().await;
    let first = desk.send("a.txt", b"same").await;
    let path = desk.given(&first).await;
    let (ids, hashes) = desk.delete(&first).await;

    let turn = desk.cache.in_use.read().await;
    let mut forgetting = pin!(desk.cache.forget(&desk.store, &ids, hashes));
    assert!(blocked(forgetting.as_mut()), "waits for turns taking files");
    let second = desk.send("a.txt", b"same").await;
    drop(turn);
    forgetting.await.unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"same", "it is used again by now");

    let removal = desk.cache.in_use.write().await;
    let mut given = pin!(desk.given(&second));
    let elsewhere = async {
        for _ in 0..50 {
            desk.store.list_threads().await.unwrap();
            tokio::task::spawn_blocking(|| ()).await.unwrap();
        }
    };
    tokio::select! {
        biased;
        _ = given.as_mut() => panic!("a turn waits for a removal under way"),
        () = elsewhere => {}
    }
    fs::remove_file(&path).unwrap();
    drop(removal);
    assert_eq!(fs::read(given.await).unwrap(), b"same");
}

#[tokio::test]
async fn files_written_by_an_older_build_go_with_their_thread() {
    let desk = Desk::new().await;
    let (first, second) = (
        desk.send("a.txt", b"same").await,
        desk.send("a.txt", b"same").await,
    );
    let shared = desk.given(&first).await;
    let old = |message: &Message| {
        let name = AttachmentCache::old_name(&message.id);
        desk.directory.path().join(format!("cache/{name}-0.txt"))
    };
    fs::write(old(&first), b"same").unwrap();
    fs::write(old(&second), b"same").unwrap();
    desk.forget(&first).await;
    assert!(!old(&first).exists());
    assert!(old(&second).exists() && shared.exists());
}

#[tokio::test]
async fn a_file_is_kept_for_a_message_still_waiting_to_be_moved() {
    let desk = Desk::new().await;
    let (first, second) = (
        desk.send("a.txt", b"same").await,
        desk.send("a.txt", b"same").await,
    );
    let path = desk.given(&first).await;
    let sql = rusqlite::Connection::open(desk.directory.path().join("state.sqlite")).unwrap();
    sql.execute_batch(
        "CREATE TABLE message_attachments (message_id TEXT NOT NULL REFERENCES projection_messages(message_id) ON DELETE CASCADE,
           ordinal INTEGER NOT NULL, size INTEGER NOT NULL, content BLOB NOT NULL, PRIMARY KEY (message_id, ordinal));
         INSERT INTO message_attachments SELECT message_id,ordinal,size,content
           FROM attachment_refs JOIN attachment_blobs USING(sha256);
         DELETE FROM attachment_refs;",
    )
    .unwrap();
    desk.forget(&first).await;
    assert!(path.exists());
    desk.forget(&second).await;
    assert!(!path.exists());
}
