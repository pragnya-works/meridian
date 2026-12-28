#![expect(clippy::disallowed_methods)]

use super::*;
use chrono::{DateTime, TimeDelta, Utc};
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId};
use meridian_core::orchestration::{
    OrchestrationCommand as Command, Orchestrator, TerminalRunStatus,
};
use meridian_store::Store;
use serde_json::{Value, json};

const NOW: DateTime<Utc> = DateTime::<Utc>::UNIX_EPOCH;

fn create(thread_id: &ThreadId) -> Command {
    Command::ThreadCreate {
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
        initial_message: None,
    }
}

fn send(thread_id: &ThreadId) -> Command {
    Command::MessageDispatch {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: "go".into(),
        attachments: vec![],
        output_schema: None,
    }
}

fn start(thread_id: &ThreadId, run_id: RunId) -> Command {
    Command::ProviderTurnStarted {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id,
    }
}

fn thread(working: bool) -> (ThreadId, LiveThread) {
    let thread_id = ThreadId::new();
    let mut state = ThreadState::default();
    let run = |state: &mut ThreadState, command: Command| {
        for event in Orchestrator::decide(state, &command, NOW).unwrap().events {
            state.apply(&event);
        }
    };
    run(&mut state, create(&thread_id));
    run(&mut state, send(&thread_id));
    if working {
        let run_id = state.runs[0].id.clone();
        run(&mut state, start(&thread_id, run_id));
    }
    (thread_id, LiveThread::from(state))
}

fn small_memory() -> LiveThreads {
    LiveThreads {
        budget_bytes: 100,
        ..LiveThreads::default()
    }
}

impl LiveThreads {
    fn admit(&mut self, bytes: usize, now: Instant) -> ThreadId {
        let (thread_id, mut thread) = thread(true);
        thread.bytes = Some(bytes);
        self.keep(thread_id.clone(), thread, now);
        thread_id
    }

    fn holds(&self, thread_id: &ThreadId) -> bool {
        self.kept.contains_key(thread_id)
    }
}

#[test]
fn only_threads_with_an_agent_at_work_stay_in_memory() {
    let mut live = LiveThreads::default();
    let now = Instant::now();
    let (waiting, thread_waiting) = thread(false);
    live.keep(waiting.clone(), thread_waiting, now);
    assert!(
        !live.holds(&waiting),
        "a queued message alone keeps nothing"
    );
    let empty = LiveThread::from(ThreadState::default());
    live.keep(ThreadId::new(), empty, now);
    assert!(live.kept.is_empty());

    let working = live.admit(1, now);
    assert!(live.holds(&working));
    let taken = live.take(&working).unwrap();
    assert!(!live.holds(&working), "whoever takes it must give it back");
    assert_eq!(taken.state().runs.len(), 1);
    assert!(live.take(&working).is_none());
}

#[test]
fn only_a_working_thread_is_measured() {
    let (_, mut idle) = thread(false);
    assert_eq!((idle.bytes_if_working(), idle.bytes), (None, None));
    let mut live = LiveThreads::default();
    let (thread_id, working) = thread(true);
    let whole = whole(working.state());
    assert_eq!(working.bytes, None);
    live.keep(thread_id.clone(), working, Instant::now());
    assert_eq!(live.kept[&thread_id].bytes, whole);
    assert_eq!(live.take(&thread_id).unwrap().bytes, Some(whole));
}

#[test]
fn memory_is_bounded_and_busy_threads_are_not_pushed_out() {
    let mut live = small_memory();
    let start = Instant::now();
    let later = start + QUIET - Duration::from_nanos(1);
    let first = live.admit(60, start);
    let second = live.admit(40, start);
    assert!(live.holds(&first) && live.holds(&second), "exactly full");
    let third = live.admit(1, later);
    assert!(!live.holds(&third), "neither of the others is quiet yet");
    assert!(live.holds(&first) && live.holds(&second));

    let kept = live.take(&second).unwrap();
    live.keep(second.clone(), kept, later);
    let fourth = live.admit(50, start + QUIET);
    assert!(live.holds(&fourth) && live.holds(&second));
    assert!(!live.holds(&first), "the quiet one makes room");
    let held = live.kept.values().map(|kept| kept.bytes);
    assert_eq!(held.sum::<usize>(), 90);
}

#[test]
fn a_thread_larger_than_the_whole_budget_is_kept_while_it_is_alone() {
    let mut live = small_memory();
    let now = Instant::now();
    let huge = live.admit(1_000, now);
    assert!(live.holds(&huge));
    let other = live.admit(1, now);
    assert!(live.holds(&huge) && !live.holds(&other));
}

#[test]
fn threads_give_way_only_to_one_that_costs_more_to_read_than_all_of_them() {
    let now = Instant::now();
    for (small, newcomer, gives_way) in [
        (&[1][..], 1_000, true),
        (&[40, 50], 95, true),
        (&[40, 50], 91, true),
        (&[40, 50], 90, false),
        (&[30, 60], 40, true),
        (&[50, 50], 90, false),
        (&[60], 60, false),
        (&[60], 61, true),
        (&[30, 70], 60, false),
    ] {
        let mut live = small_memory();
        let held = small.iter().map(|bytes| live.admit(*bytes, now));
        let held = held.collect::<Vec<_>>();
        let newcomer_id = live.admit(newcomer, now);
        let left = held.iter().filter(|thread| live.holds(thread)).count();
        assert_eq!(live.holds(&newcomer_id), gives_way, "{small:?} {newcomer}");
        assert_eq!(left == held.len(), !gives_way, "{small:?} {newcomer}");
        for (thread, bytes) in held.iter().zip(small) {
            if !live.holds(thread) && gives_way {
                live.admit(*bytes, now);
                assert!(live.holds(&newcomer_id), "they never take turns");
            }
        }
    }
}

#[test]
fn quiet_threads_stay_when_dropping_them_would_not_help() {
    let mut live = small_memory();
    let start = Instant::now();
    let quiet = live.admit(10, start);
    let busy = live.admit(80, start + QUIET);
    let refused = live.admit(70, start + QUIET);
    assert!(live.holds(&quiet) && live.holds(&busy) && !live.holds(&refused));
}

#[test]
fn values_count_for_the_memory_they_take_and_not_for_their_length_as_text() {
    let map_node = 11 * (size_of::<String>() + size_of::<Value>());
    let slot = size_of::<Value>();
    let smallest_list = 4 * slot;
    let run_with = |value: Value| {
        let (_, thread) = thread(true);
        let mut run = thread.state.runs[0].clone();
        run.metadata.insert("of the agent".into(), value);
        footprint(&run)
    };
    let nothing = run_with(json!([]));
    for (value, held) in [
        (json!("x".repeat(5_000)), 5_000),
        (json!(vec![1; 1_000]), 1_000 * slot),
        (json!(vec![[1]; 1_000]), 1_000 * (slot + smallest_list)),
        (
            json!(vec![json!({"a": 1}); 1_000]),
            1_000 * (slot + map_node),
        ),
        (
            json!([[[[{"a": {"b": {}}}]]]]),
            4 * smallest_list + 2 * map_node,
        ),
    ] {
        let counted = run_with(value) - nothing;
        assert!(counted + smallest_list >= held, "{counted} for {held}");
        assert!(counted <= held * 3 + 2_000, "{counted} for {held}");
    }
}

#[tokio::test]
async fn memory_equals_the_database_even_when_the_clock_stands_still_or_goes_back() {
    let store = Store::open_in_memory().await.unwrap();
    let thread_id = ThreadId::new();
    let mut live = LiveThread::from(ThreadState::default());
    live.bytes = Some(0);
    let tick =
        |micros: i64| NOW + TimeDelta::days(400) + TimeDelta::nanoseconds(micros * 1_000 + 7);
    let mut commands = vec![(tick(0), create(&thread_id))];
    for time in [50, 50, 50, 40, 60, 30, 30] {
        commands.push((tick(time), send(&thread_id)));
    }
    for (now, command) in commands {
        let decision = Orchestrator::decide(live.state(), &command, now).unwrap();
        let outcome = store.append_command(command, decision).await.unwrap();
        let committed = store.events_after(outcome.first_sequence - 1, 100).await;
        live.apply(&committed.unwrap());
        let loaded = store.load_thread(thread_id.clone()).await.unwrap();
        assert_eq!(*live.state(), loaded);
        assert_eq!(live.bytes, Some(whole(&loaded)));
    }
    assert_eq!(live.state().messages.len(), 7);
}

#[test]
fn a_reply_that_is_replaced_by_a_longer_one_counts_once() {
    let (thread_id, mut live) = thread(true);
    let run_id = live.state().runs[0].id.clone();
    let message_id = MessageId::new();
    let before = live.bytes_if_working().unwrap();
    let mut sequence = 0;
    let mut save = |live: &mut LiveThread, command: Command| {
        let decision = Orchestrator::decide(live.state(), &command, NOW).unwrap();
        let committed = decision.events.into_iter().map(|event| {
            sequence += 1;
            StoredEvent { sequence, event }
        });
        live.apply(&committed.collect::<Vec<_>>());
        assert_eq!(live.bytes, Some(whole(live.state())));
    };
    for _ in 0..50 {
        let piece = Command::ProviderAssistantMessage {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            message_id: message_id.clone(),
            text: "x".repeat(1_000),
            delta: true,
            stream_timing: None,
        };
        save(&mut live, piece);
    }
    let grown = live.bytes.unwrap() - before;
    assert!(
        (100_000..110_000).contains(&grown),
        "message and item: {grown}"
    );
    save(
        &mut live,
        Command::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id,
            status: TerminalRunStatus::Completed,
            error: None,
        },
    );
    assert!(!live.is_working());
}
