use super::{create_command, now};
use chrono::TimeDelta;
use meridian_core::domain::{MessageRole, ThreadState, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{CommandId, MessageId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{
    DomainEventKind, OrchestrationCommand, Orchestrator, TerminalRunStatus,
};
use meridian_store::Store;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};

struct Turn {
    _directory: tempfile::TempDir,
    database: PathBuf,
    store: Store,
    thread_id: ThreadId,
    run_id: RunId,
    clock: AtomicI64,
}

impl Turn {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.sqlite");
        let store = Store::open(&database).await.unwrap();
        let thread_id = ThreadId::new();
        let mut turn = Self {
            _directory: directory,
            database,
            store,
            thread_id: thread_id.clone(),
            run_id: RunId::new(),
            clock: AtomicI64::new(0),
        };
        turn.append(create_command(thread_id.clone())).await;
        turn.run_id = turn.load().await.runs[0].id.clone();
        turn.append(OrchestrationCommand::ProviderTurnStarted {
            command_id: CommandId::new(),
            thread_id,
            run_id: turn.run_id.clone(),
        })
        .await;
        turn
    }

    async fn load(&self) -> ThreadState {
        self.store
            .load_thread(self.thread_id.clone())
            .await
            .unwrap()
    }

    async fn append(&self, command: OrchestrationCommand) {
        let seconds = self.clock.fetch_add(1, Ordering::Relaxed);
        let at = now() + TimeDelta::seconds(seconds);
        let decision = Orchestrator::decide(&self.load().await, &command, at).unwrap();
        self.store.append_command(command, decision).await.unwrap();
    }

    async fn say(&self, message_id: &MessageId, text: &str) {
        self.append(OrchestrationCommand::ProviderAssistantMessage {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            message_id: message_id.clone(),
            text: text.into(),
            delta: true,
            stream_timing: None,
        })
        .await;
    }

    async fn output(&self, item_id: &TurnItemId, text: &str, status: TurnItemStatus) {
        self.append(OrchestrationCommand::ProviderTurnItemUpdate {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            item_id: item_id.clone(),
            parent_item_id: None,
            kind: TurnItemKind::CommandOutput,
            status,
            title: None,
            text: Some(text.into()),
            payload: None,
            append_text: true,
        })
        .await;
    }

    async fn finish(&self) {
        self.append(OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            status: TerminalRunStatus::Completed,
            error: None,
        })
        .await;
    }

    async fn texts_of(&self, entity: &str) -> Vec<String> {
        let events = self.store.events_after(0, 100_000).await.unwrap();
        let texts = events
            .into_iter()
            .filter_map(|stored| match stored.event.kind {
                DomainEventKind::MessageUpdated { message } if message.id.as_str() == entity => {
                    Some(message.text)
                }
                DomainEventKind::TurnItemUpdated { item } if item.id.as_str() == entity => {
                    Some(item.text.unwrap_or_default())
                }
                _ => None,
            });
        texts.collect()
    }

    async fn replayed(&self) -> ThreadState {
        let mut state = ThreadState::default();
        for stored in self.store.events_after(0, 100_000).await.unwrap() {
            state.apply(&stored.event);
        }
        state
    }

    fn tracked(&self) -> i64 {
        let sql = rusqlite::Connection::open(&self.database).unwrap();
        let query = "SELECT COUNT(*) FROM streamed_snapshots";
        sql.query_row(query, [], |row| row.get(0)).unwrap()
    }

    fn logged_bytes(&self) -> i64 {
        let sql = rusqlite::Connection::open(&self.database).unwrap();
        let query = "SELECT SUM(length(payload_json)) FROM events";
        sql.query_row(query, [], |row| row.get(0)).unwrap()
    }
}

#[tokio::test]
async fn a_streamed_reply_leaves_its_first_and_latest_text_in_the_log() {
    let turn = Turn::new().await;
    let (reply, output) = (MessageId::new(), TurnItemId::new());
    let mut said = String::new();
    for piece in ["a", "b", "c", "d"] {
        turn.say(&reply, piece).await;
        turn.output(&output, piece, TurnItemStatus::Streaming).await;
        said.push_str(piece);
        let kept = match said.as_str() {
            "a" => vec!["a".to_owned()],
            latest => vec!["a".to_owned(), latest.to_owned()],
        };
        assert_eq!(turn.texts_of(reply.as_str()).await, kept);
        assert_eq!(turn.texts_of(output.as_str()).await, kept);
        assert_eq!(turn.replayed().await, turn.load().await);
    }
    assert_eq!(turn.tracked(), 3, "a reply is a message and an item");
    turn.output(&output, "!", TurnItemStatus::Completed).await;
    assert_eq!(turn.texts_of(output.as_str()).await, ["a", "abcd!"]);
    turn.finish().await;
    assert_eq!(turn.texts_of(reply.as_str()).await, ["a", "abcd"]);
    assert_eq!(turn.replayed().await, turn.load().await);
    assert_eq!(turn.tracked(), 0, "nothing is tracked once it is done");
}

#[tokio::test]
async fn the_log_grows_with_the_reply_and_not_with_its_pieces() {
    let mut grown = vec![];
    for pieces in [4, 200] {
        let turn = Turn::new().await;
        let before = turn.logged_bytes();
        let reply = MessageId::new();
        for _ in 0..pieces {
            turn.say(&reply, &"x".repeat(20_000 / pieces)).await;
        }
        turn.finish().await;
        grown.push(turn.logged_bytes() - before);
    }
    assert!(grown[1] <= grown[0], "{grown:?}");
    assert!(grown[1] < 3 * 20_000, "{grown:?}");
}

#[tokio::test]
async fn a_reply_cut_short_by_a_restart_goes_on_replacing_its_latest_text() {
    let mut turn = Turn::new().await;
    let reply = MessageId::new();
    turn.say(&reply, "one ").await;
    turn.say(&reply, "two ").await;
    turn.store = Store::open(&turn.database).await.unwrap();
    assert_eq!(turn.load().await.messages[1].text, "one two ");
    turn.say(&reply, "three").await;
    assert_eq!(
        turn.texts_of(reply.as_str()).await,
        ["one ", "one two three"]
    );
    assert_eq!(turn.load().await.messages[1].role, MessageRole::Assistant);
}

#[tokio::test]
async fn snapshots_an_older_build_wrote_are_left_as_they_are() {
    let turn = Turn::new().await;
    let reply = MessageId::new();
    for piece in ["a", "b", "c"] {
        turn.say(&reply, piece).await;
        let sql = rusqlite::Connection::open(&turn.database).unwrap();
        sql.execute("DELETE FROM streamed_snapshots", []).unwrap();
    }
    assert_eq!(turn.texts_of(reply.as_str()).await, ["a", "ab", "abc"]);
    turn.say(&reply, "d").await;
    turn.say(&reply, "e").await;
    turn.finish().await;
    let texts = turn.texts_of(reply.as_str()).await;
    assert_eq!(texts, ["a", "ab", "abc", "abcd", "abcde"]);
    assert_eq!(turn.replayed().await, turn.load().await);
}

#[tokio::test]
async fn a_message_sent_again_is_still_recognised_after_a_long_reply() {
    let turn = Turn::new().await;
    let sent = turn.load().await.messages[0].clone();
    let reply = MessageId::new();
    for _ in 0..5 {
        turn.say(&reply, "more ").await;
    }
    turn.finish().await;
    let again = turn.store.submitted_message(
        turn.thread_id.clone(),
        sent.id.clone(),
        sent.text.clone(),
        vec![],
    );
    assert!(again.await.unwrap().unwrap().duplicate);
}

#[tokio::test]
async fn deleting_a_thread_forgets_what_it_was_streaming() {
    let turn = Turn::new().await;
    turn.say(&MessageId::new(), "partial").await;
    let sql = rusqlite::Connection::open(&turn.database).unwrap();
    sql.execute(
        "INSERT INTO streamed_snapshots(entity_id,thread_id) VALUES ('other','thr_other')",
        [],
    )
    .unwrap();
    let leftover = "INSERT INTO streamed_snapshots(entity_id,thread_id) VALUES ('stray',?1)";
    turn.finish().await;
    sql.execute(leftover, [turn.thread_id.as_str()]).unwrap();
    for command in [
        OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id: turn.thread_id.clone(),
            archived: true,
        },
        OrchestrationCommand::ThreadDelete {
            command_id: CommandId::new(),
            thread_id: turn.thread_id.clone(),
            archived_before: None,
        },
    ] {
        turn.append(command).await;
    }
    assert_eq!(turn.tracked(), 1, "only the other thread's is left");
}
