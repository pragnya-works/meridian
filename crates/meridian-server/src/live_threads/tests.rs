use super::*;
use chrono::TimeDelta;
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId};
use meridian_core::orchestration::{OrchestrationCommand as Command, Orchestrator};
use meridian_store::Store;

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

fn thread(bytes: usize, working: bool) -> (ThreadId, LiveThread) {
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
    let loaded = LoadedThread { state, bytes };
    (thread_id, LiveThread::from(loaded))
}

fn small_memory() -> LiveThreads {
    LiveThreads {
        budget_bytes: 100,
        ..LiveThreads::default()
    }
}

impl LiveThreads {
    fn admit(&mut self, bytes: usize, now: Instant) -> ThreadId {
        let (thread_id, thread) = thread(bytes, true);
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
    let (waiting, thread_waiting) = thread(1, false);
    live.keep(waiting.clone(), thread_waiting, now);
    assert!(
        !live.holds(&waiting),
        "a queued message alone keeps nothing"
    );
    let empty = LiveThread::from(LoadedThread::default());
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
    let held = live.kept.values().map(|kept| kept.thread.bytes());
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
fn a_thread_is_read_again_once_its_size_is_a_guess() {
    let mut live = LiveThreads::default();
    let now = Instant::now();
    for (loaded, grown, kept) in [
        (0, GROWTH_BYTES, true),
        (0, GROWTH_BYTES + 1, false),
        (GROWTH_BYTES * 2, GROWTH_BYTES * 2, true),
        (GROWTH_BYTES * 2, GROWTH_BYTES * 2 + 1, false),
    ] {
        let (thread_id, mut thread) = thread(loaded, true);
        thread.grown_bytes = grown;
        live.keep(thread_id.clone(), thread, now);
        assert_eq!(live.holds(&thread_id), kept, "{loaded} {grown}");
        live.take(&thread_id);
    }
}

#[tokio::test]
async fn memory_equals_the_database_even_when_the_clock_stands_still_or_goes_back() {
    let store = Store::open_in_memory().await.unwrap();
    let thread_id = ThreadId::new();
    let mut live = LiveThread::from(LoadedThread::default());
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
        let loaded = store.open_thread(thread_id.clone()).await.unwrap();
        assert_eq!(*live.state(), loaded.state);
    }
    assert_eq!(live.state().messages.len(), 7);
    let loaded = store.open_thread(thread_id).await.unwrap();
    assert!(loaded.bytes > 1_000 && live.grown_bytes >= loaded.bytes);
}
