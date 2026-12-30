use super::selection;
use meridian_core::domain::{
    MessageRole, MessageStatus, RunStatus, RuntimeMode, ThreadState, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{DomainEventKind, TerminalRunStatus};
use meridian_provider::{
    ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent, ProviderRegistry,
    ProviderTurnRequest,
};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime};
use meridian_store::{Store, StoredEvent};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{Duration, timeout};

struct Puppet(mpsc::UnboundedSender<Turn>);

struct Turn {
    thread_id: ThreadId,
    run_id: RunId,
    message_id: MessageId,
    events: mpsc::Sender<ProviderEvent>,
    over: oneshot::Sender<()>,
}

#[async_trait::async_trait]
impl ProviderDriver for Puppet {
    fn instance_id(&self) -> &str {
        "replay"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "replay".into(),
            display_name: "Puppet".into(),
            driver: "test".into(),
            capabilities: Default::default(),
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let (over, waiting) = oneshot::channel();
        let turn = Turn {
            thread_id: request.thread.id,
            run_id: request.run.id,
            message_id: MessageId::new(),
            events,
            over,
        };
        turn.emit(ProviderEvent::TurnStarted {
            thread_id: turn.thread_id.clone(),
            run_id: turn.run_id.clone(),
        })
        .await;
        let _ = self.0.send(turn);
        let _ = waiting.await;
        Ok(())
    }
}

impl Turn {
    async fn emit(&self, event: ProviderEvent) {
        self.events.send(event).await.unwrap();
    }

    async fn say(&self, text: &str) {
        self.emit(ProviderEvent::AssistantDelta {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            message_id: self.message_id.clone(),
            text: text.into(),
            stream_timing: None,
        })
        .await;
    }

    async fn output(&self, item_id: &TurnItemId, text: &str, status: TurnItemStatus) {
        self.emit(ProviderEvent::TurnItemUpdate {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            item_id: item_id.clone(),
            parent_item_id: None,
            kind: TurnItemKind::CommandOutput,
            status,
            title: Some("cargo test".into()),
            text: Some(text.into()),
            payload: None,
            append_text: true,
        })
        .await;
    }

    async fn finish(self) {
        self.emit(ProviderEvent::TurnFinished {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            status: TerminalRunStatus::Completed,
            error: None,
        })
        .await;
        let _ = self.over.send(());
    }
}

struct Theatre {
    _directory: tempfile::TempDir,
    database: PathBuf,
    runtime: Runtime,
    project_id: ProjectId,
    events: broadcast::Receiver<Vec<StoredEvent>>,
    turns: mpsc::UnboundedReceiver<Turn>,
}

async fn open(database: &PathBuf) -> (Runtime, mpsc::UnboundedReceiver<Turn>) {
    let (stage, turns) = mpsc::unbounded_channel();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(Puppet(stage)));
    let store = Store::open(database).await.unwrap();
    (Runtime::new(store, providers).await.unwrap(), turns)
}

impl Theatre {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.sqlite");
        let (runtime, turns) = open(&database).await;
        let project_id = ProjectId::new();
        let project = CreateProjectInput {
            project_id: project_id.clone(),
            title: "Streaming".into(),
            workspace_root: directory.path().display().to_string(),
        };
        runtime.create_project(project).await.unwrap();
        Self {
            _directory: directory,
            database,
            events: runtime.subscribe_events(),
            runtime,
            project_id,
            turns,
        }
    }

    async fn thread(&self) -> ThreadId {
        let thread_id = ThreadId::new();
        let create = CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id: self.project_id.clone(),
            title: "Named".into(),
            model_selection: selection(),
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: Default::default(),
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: None,
        };
        self.runtime.create_thread(create).await.unwrap();
        thread_id
    }

    async fn start(&mut self, thread_id: &ThreadId) -> Turn {
        self.send(thread_id).await;
        let turn = timeout(Duration::from_secs(60), self.turns.recv()).await;
        let turn = turn.unwrap().unwrap();
        assert_eq!(turn.thread_id, *thread_id);
        self.sees_run(&turn.run_id, RunStatus::Running).await;
        turn
    }

    async fn send(&self, thread_id: &ThreadId) {
        let send = DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "go".into(),
        };
        self.runtime.dispatch_message(send).await.unwrap();
    }

    async fn sees(&mut self, wanted: impl Fn(&DomainEventKind) -> bool) {
        let watching = async {
            loop {
                let batch = self.events.recv().await.unwrap();
                if batch.iter().any(|stored| wanted(&stored.event.kind)) {
                    return;
                }
            }
        };
        let seen = timeout(Duration::from_secs(60), watching).await;
        seen.expect("the update never arrived");
    }

    async fn sees_run(&mut self, run_id: &RunId, status: RunStatus) {
        self.sees(|kind| {
            matches!(kind, DomainEventKind::RunUpdated { run }
                if run.id == *run_id && run.status == status)
        })
        .await;
    }

    async fn sees_text(&mut self, turn: &Turn, text: &str) {
        self.sees(|kind| {
            matches!(kind, DomainEventKind::MessageUpdated { message }
                if message.id == turn.message_id && message.text == text)
        })
        .await;
    }

    async fn finish(&mut self, turn: Turn) {
        let run_id = turn.run_id.clone();
        turn.finish().await;
        self.sees_run(&run_id, RunStatus::Completed).await;
    }

    fn connect(&self) -> rusqlite::Connection {
        let connection = rusqlite::Connection::open(&self.database).unwrap();
        connection.busy_timeout(Duration::from_secs(60)).unwrap();
        connection
    }

    fn sql(&self, script: &str) {
        self.connect().execute_batch(script).unwrap();
    }

    async fn load(&self, thread_id: &ThreadId) -> ThreadState {
        self.runtime.load_thread(thread_id.clone()).await.unwrap()
    }

    async fn replayed(&self, thread_id: &ThreadId) -> ThreadState {
        let mut state = ThreadState::default();
        for stored in self.runtime.events_after(0, 100_000).await.unwrap() {
            if stored.event.thread_id == *thread_id {
                state.apply(&stored.event);
            }
        }
        state
    }
}

const HIDE_FINISHED_TURNS: &str = "
    CREATE TABLE hidden AS SELECT rowid AS place,payload_json FROM projection_turn_items;
    UPDATE projection_turn_items SET payload_json='{unreadable';";
const SHOW_FINISHED_TURNS: &str = "
    UPDATE projection_turn_items SET payload_json=(SELECT payload_json FROM hidden
      WHERE place=projection_turn_items.rowid) WHERE rowid IN (SELECT place FROM hidden);
    DROP TABLE hidden;";

#[tokio::test]
async fn a_streamed_reply_never_reads_the_finished_turns_again() {
    let mut theatre = Theatre::new().await;
    let thread_id = theatre.thread().await;
    let first = theatre.start(&thread_id).await;
    first.say("done long ago").await;
    theatre.finish(first).await;

    let turn = theatre.start(&thread_id).await;
    theatre.sql(HIDE_FINISHED_TURNS);
    let mut said = String::new();
    for piece in 0..40 {
        let piece = format!("{piece} ");
        turn.say(&piece).await;
        said.push_str(&piece);
        theatre.sees_text(&turn, &said).await;
    }
    theatre.sql(SHOW_FINISHED_TURNS);
    let reply = turn.message_id.clone();
    theatre.finish(turn).await;

    let state = theatre.load(&thread_id).await;
    let saved = state.messages.iter().find(|message| message.id == reply);
    assert_eq!(saved.unwrap().text, said);
    assert_eq!(saved.unwrap().status, MessageStatus::Completed);
    assert_eq!(state.runs.len(), 2);
    assert_eq!(theatre.replayed(&thread_id).await, state);
}

#[tokio::test]
async fn a_write_that_fails_makes_the_next_one_read_the_database() {
    let mut theatre = Theatre::new().await;
    let thread_id = theatre.thread().await;
    let turn = theatre.start(&thread_id).await;
    turn.say("one").await;
    theatre.sees_text(&turn, "one").await;
    let edit = "UPDATE projection_messages SET payload_json=json_set(payload_json,'$.text','disk')
        WHERE role='\"assistant\"';";
    theatre.sql(edit);
    turn.say(" two").await;
    theatre.sees_text(&turn, "one two").await;

    theatre.sql(edit);
    theatre.sql(
        "CREATE TRIGGER full BEFORE INSERT ON events WHEN NEW.event_type='turn-item.updated'
         BEGIN SELECT RAISE(ABORT,'disk full'); END;",
    );
    turn.say(" lost").await;
    let item = TurnItemId::new();
    turn.output(&item, "also lost", TurnItemStatus::Streaming)
        .await;
    let run = turn.run_id.clone();
    turn.emit(ProviderEvent::ContextUsage {
        thread_id: thread_id.clone(),
        run_id: run,
        usage: meridian_core::domain::ContextUsage::new(7, Some(100)),
    })
    .await;
    theatre
        .sees(|kind| matches!(kind, DomainEventKind::ThreadUpdated { .. }))
        .await;
    theatre.sql("DROP TRIGGER full;");
    turn.say(" three").await;
    theatre.sees_text(&turn, "disk three").await;
    theatre.finish(turn).await;
    let state = theatre.load(&thread_id).await;
    assert_eq!(state.messages.last().unwrap().text, "disk three");
    assert!(state.turn_items.iter().all(|known| known.id != item));
}

#[tokio::test]
async fn threads_streaming_at_once_keep_to_themselves() {
    let mut theatre = Theatre::new().await;
    let mut turns = vec![];
    for _ in 0..4 {
        let thread_id = theatre.thread().await;
        turns.push(theatre.start(&thread_id).await);
    }
    let items = turns.iter().map(|_| TurnItemId::new()).collect::<Vec<_>>();
    for round in 0..15 {
        for (index, turn) in turns.iter().enumerate() {
            turn.say(&format!("{index}.{round} ")).await;
            let output = format!("out {index}.{round}\n");
            turn.output(&items[index], &output, TurnItemStatus::Streaming)
                .await;
        }
    }
    for (index, turn) in turns.into_iter().enumerate() {
        let thread_id = turn.thread_id.clone();
        theatre.send(&thread_id).await;
        turn.output(&items[index], "end", TurnItemStatus::Completed)
            .await;
        theatre.finish(turn).await;
        let queued = timeout(Duration::from_secs(60), theatre.turns.recv()).await;
        theatre.finish(queued.unwrap().unwrap()).await;

        let state = theatre.load(&thread_id).await;
        let rounds = (0..15).map(|round| format!("{index}.{round} "));
        let reply = state
            .messages
            .iter()
            .find(|message| message.role == MessageRole::Assistant)
            .unwrap();
        assert_eq!(reply.text, rounds.collect::<String>());
        let output = state.turn_items.iter().find(|item| item.id == items[index]);
        let lines = (0..15).map(|round| format!("out {index}.{round}\n"));
        let expected = lines.collect::<String>() + "end";
        assert_eq!(output.unwrap().text.as_deref(), Some(expected.as_str()));
        assert_eq!(state.runs.len(), 2);
        assert_eq!(theatre.replayed(&thread_id).await, state);
    }
}

#[tokio::test]
async fn a_reply_cut_short_by_a_crash_is_still_there_and_the_thread_goes_on() {
    let mut theatre = Theatre::new().await;
    let thread_id = theatre.thread().await;
    let turn = theatre.start(&thread_id).await;
    turn.say("half a").await;
    turn.say(" reply").await;
    theatre.sees_text(&turn, "half a reply").await;
    let partial = turn.message_id.clone();

    let copy = theatre._directory.path().join("after-crash.sqlite");
    theatre
        .connect()
        .execute("VACUUM INTO ?1", [copy.to_str().unwrap()])
        .unwrap();
    drop(turn);
    let (runtime, turns) = open(&copy).await;
    theatre.events = runtime.subscribe_events();
    theatre.runtime = runtime;
    theatre.turns = turns;
    theatre.database = copy;
    let settled = async {
        loop {
            let state = theatre
                .runtime
                .load_thread(thread_id.clone())
                .await
                .unwrap();
            if state.runs[0].status.is_terminal() {
                return state;
            }
            theatre.events.recv().await.unwrap();
        }
    };
    let state = timeout(Duration::from_secs(60), settled).await.unwrap();
    let kept = state.messages.iter().find(|message| message.id == partial);
    assert_eq!(kept.unwrap().text, "half a reply");

    if state.thread.unwrap().queue_paused {
        let _ = theatre.runtime.resume_queue(thread_id.clone()).await;
    }
    let turn = theatre.start(&thread_id).await;
    turn.say("whole").await;
    theatre.finish(turn).await;
    let state = theatre.load(&thread_id).await;
    assert_eq!(state.messages.last().unwrap().text, "whole");
    assert_eq!(theatre.replayed(&thread_id).await, state);
}
