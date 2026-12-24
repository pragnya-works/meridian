//! End-to-end coverage for turns that outlive a change to the agent that runs
//! them.
//!
//! These tests drive the runtime worker, not the registry helpers on their own.

use async_trait::async_trait;
use meridian_core::domain::{
    InteractionMode, Message, MessageStatus, ModelSelection, RunStatus, RuntimeMode,
};
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{DomainEventKind, MessageInput, TerminalRunStatus};
use meridian_provider::{
    ProviderAttachment, ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError,
    ProviderEvent, ProviderRegistry, ProviderTurnRequest, SteerDelivery,
};
use meridian_server::{CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime};
use meridian_store::{Store, StoredEvent};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{Duration, timeout};

fn selection(provider: &str) -> ModelSelection {
    ModelSelection {
        provider_instance_id: provider.to_owned(),
        model: None,
        options: Default::default(),
    }
}

async fn wait_for_run_status(
    events: &mut tokio::sync::broadcast::Receiver<Vec<StoredEvent>>,
    run_id: &RunId,
    status: RunStatus,
) {
    timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Ok(batch) => {
                    let matched = batch.iter().any(|stored| match &stored.event.kind {
                        DomainEventKind::RunUpdated { run } => {
                            run.id == *run_id && run.status == status
                        }
                        _ => false,
                    });
                    if matched {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("event stream closed")
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {run_id} to become {status:?}"));
}

async fn wait_until(notify: &Notify, ready: impl Fn() -> bool) {
    timeout(Duration::from_secs(5), async {
        loop {
            let notified = notify.notified();
            if ready() {
                return;
            }
            notified.await;
        }
    })
    .await
    .expect("timed out waiting for the provider");
}

async fn open_thread(
    runtime: &Runtime,
    project_id: &ProjectId,
    provider: &str,
    text: &str,
) -> (ThreadId, RunId) {
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id: project_id.clone(),
            title: text.to_owned(),
            model_selection: selection(provider),
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: text.to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();
    let run_id = runtime.load_thread(thread_id.clone()).await.unwrap().runs[0]
        .id
        .clone();
    (thread_id, run_id)
}

struct Exit {
    exits: Arc<AtomicUsize>,
    progress: Arc<Notify>,
}

impl Drop for Exit {
    fn drop(&mut self) {
        self.exits.fetch_add(1, Ordering::SeqCst);
        self.progress.notify_waiters();
    }
}

/// A driver that stays inside `start_turn` until the test lets it finish.
/// Disable removes it from the registry; the counts show which Arc stop,
/// steer, and close actually reached.
struct Held {
    id: String,
    display_name: String,
    starts: AtomicUsize,
    interrupts: AtomicUsize,
    steers: AtomicUsize,
    closes: Mutex<Vec<ThreadId>>,
    steered: Mutex<Vec<(RunId, String)>>,
    interrupted: Mutex<HashSet<RunId>>,
    finish_all: AtomicBool,
    progress: Arc<Notify>,
    exits: Arc<AtomicUsize>,
    start_gate: watch::Sender<bool>,
    // Keeps `send` from dropping the value when the turn has not subscribed yet.
    _start_keepalive: watch::Receiver<bool>,
}

impl Held {
    fn new(id: &str, display_name: &str) -> Arc<Self> {
        let (start_gate, start_keepalive) = watch::channel(false);
        Arc::new(Self {
            id: id.to_owned(),
            display_name: display_name.to_owned(),
            starts: AtomicUsize::new(0),
            interrupts: AtomicUsize::new(0),
            steers: AtomicUsize::new(0),
            closes: Mutex::new(Vec::new()),
            steered: Mutex::new(Vec::new()),
            interrupted: Mutex::new(HashSet::new()),
            finish_all: AtomicBool::new(false),
            progress: Arc::new(Notify::new()),
            exits: Arc::new(AtomicUsize::new(0)),
            start_gate,
            _start_keepalive: start_keepalive,
        })
    }

    fn release_start(&self) {
        self.start_gate.send_replace(true);
    }

    fn finish_all(&self) {
        self.finish_all.store(true, Ordering::SeqCst);
        self.progress.notify_waiters();
    }

    fn turn_done(&self, run_id: &RunId) -> bool {
        self.finish_all.load(Ordering::SeqCst)
            || self
                .interrupted
                .lock()
                .expect("interrupted set")
                .contains(run_id)
    }

    fn close_count(&self) -> usize {
        self.closes.lock().expect("closes").len()
    }

    fn closed(&self, thread_id: &ThreadId) -> bool {
        self.closes
            .lock()
            .expect("closes")
            .iter()
            .any(|closed| closed == thread_id)
    }
}

#[async_trait]
impl ProviderDriver for Held {
    fn instance_id(&self) -> &str {
        &self.id
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: self.id.clone(),
            display_name: self.display_name.clone(),
            driver: "gate".to_owned(),
            capabilities: ProviderCapabilities {
                interrupt: true,
                steer: true,
                ..ProviderCapabilities::default()
            },
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let _exit = Exit {
            exits: Arc::clone(&self.exits),
            progress: Arc::clone(&self.progress),
        };
        self.starts.fetch_add(1, Ordering::SeqCst);
        self.progress.notify_waiters();
        let mut start = self.start_gate.subscribe();
        while !*start.borrow() {
            if start.changed().await.is_err() {
                break;
            }
        }
        let thread_id = request.thread.id.clone();
        let run_id = request.run.id.clone();
        events
            .send(ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        self.progress.notify_waiters();
        loop {
            let notified = self.progress.notified();
            if self.turn_done(&run_id) {
                break;
            }
            notified.await;
        }
        let status = if self
            .interrupted
            .lock()
            .expect("interrupted set")
            .contains(&run_id)
        {
            TerminalRunStatus::Interrupted
        } else {
            TerminalRunStatus::Completed
        };
        events
            .send(ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status,
                error: None,
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        Ok(())
    }

    async fn steer_turn(
        &self,
        _thread_id: &ThreadId,
        run_id: &RunId,
        message: &Message,
        _attachments: &[ProviderAttachment],
    ) -> Result<SteerDelivery, ProviderError> {
        self.steers.fetch_add(1, Ordering::SeqCst);
        self.steered
            .lock()
            .expect("steered")
            .push((run_id.clone(), message.text.clone()));
        self.progress.notify_waiters();
        Ok(SteerDelivery::Accepted)
    }

    async fn interrupt_turn(
        &self,
        _thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<(), ProviderError> {
        self.interrupts.fetch_add(1, Ordering::SeqCst);
        self.interrupted
            .lock()
            .expect("interrupted set")
            .insert(run_id);
        self.progress.notify_waiters();
        Ok(())
    }

    async fn close_thread(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.closes.lock().expect("closes").push(thread_id);
        self.progress.notify_waiters();
        Ok(())
    }
}

async fn project(runtime: &Runtime) -> ProjectId {
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Agents".into(),
            workspace_root: std::env::temp_dir().display().to_string(),
        })
        .await
        .unwrap();
    project_id
}

#[tokio::test]
async fn disabling_a_running_agent_still_stops_and_steers_the_original_driver() {
    let held = Held::new("gate", "Original");
    let driver: Arc<dyn ProviderDriver> = held.clone();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::clone(&driver));
    let runtime = Runtime::new(Store::open_in_memory().await.unwrap(), providers.clone())
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = project(&runtime).await;
    let (thread_id, run_id) = open_thread(&runtime, &project_id, "gate", "build the gate").await;
    held.release_start();
    wait_for_run_status(&mut events, &run_id, RunStatus::Running).await;

    assert!(providers.unregister("gate"));
    assert!(
        runtime
            .providers()
            .iter()
            .all(|item| item.instance_id != "gate")
    );
    runtime
        .steer_message(
            DispatchMessageInput {
                thread_id: thread_id.clone(),
                message_id: MessageId::new(),
                text: "steer this".into(),
            },
            run_id.clone(),
        )
        .await
        .unwrap();
    wait_until(&held.progress, || held.steers.load(Ordering::SeqCst) == 1).await;
    assert_eq!(
        held.steered.lock().expect("steered").as_slice(),
        &[(run_id.clone(), "steer this".to_owned())]
    );
    timeout(Duration::from_secs(5), async {
        loop {
            let steered = runtime.load_thread(thread_id.clone()).await.unwrap();
            if steered.messages.iter().any(|message| {
                message.text == "steer this" && message.status == MessageStatus::Completed
            }) {
                return;
            }
            if events.recv().await.is_err() {
                panic!("event stream closed");
            }
        }
    })
    .await
    .expect("steered message was not delivered");

    runtime
        .interrupt_run(thread_id.clone(), run_id.clone())
        .await
        .unwrap();
    wait_until(&held.progress, || {
        held.interrupts.load(Ordering::SeqCst) == 1
    })
    .await;
    wait_for_run_status(&mut events, &run_id, RunStatus::Interrupted).await;
    wait_until(&held.progress, || held.closed(&thread_id)).await;
    assert_eq!(held.starts.load(Ordering::SeqCst), 1);
    assert_eq!(held.close_count(), 1);

    let (other, other_run) = open_thread(&runtime, &project_id, "gate", "must not start").await;
    wait_for_run_status(&mut events, &other_run, RunStatus::Failed).await;
    let failed = runtime.load_thread(other.clone()).await.unwrap();
    assert!(
        failed.runs[0]
            .error
            .as_deref()
            .unwrap()
            .contains("not registered")
    );
    assert_eq!(held.starts.load(Ordering::SeqCst), 1);
    assert!(!held.closed(&other));
}

#[tokio::test]
async fn an_agent_that_cannot_reach_its_sub_agents_refuses_before_anything_is_recorded() {
    let held = Held::new("gate", "Held");
    let mut providers = ProviderRegistry::default();
    providers.register(held.clone());
    let store = Store::open_in_memory().await.unwrap();
    let runtime = Runtime::new(store, providers).await.unwrap();
    let project_id = project(&runtime).await;
    let (thread_id, run_id) = open_thread(&runtime, &project_id, "gate", "work").await;
    let mut events = runtime.subscribe_events();
    held.release_start();
    wait_for_run_status(&mut events, &run_id, RunStatus::Running).await;
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    let item = state.turn_items[0].id.clone();
    let stop = runtime.stop_sub_agent(thread_id.clone(), item.clone());
    let error = stop.await.unwrap_err().to_string();
    assert!(
        error.contains("cannot stop one of its sub-agents"),
        "{error}"
    );
    let id = TurnItemId::new();
    let message = runtime.message_sub_agent(thread_id.clone(), item, id, "hi".into());
    let error = message.await.unwrap_err().to_string();
    assert!(error.contains("does not take messages"), "{error}");
    let after = runtime.load_thread(thread_id.clone()).await.unwrap();
    assert_eq!(after, state);
    held.finish_all();
    wait_for_run_status(&mut events, &run_id, RunStatus::Completed).await;
}

#[tokio::test]
async fn stopping_before_the_turn_is_marked_running_still_reaches_the_leased_driver() {
    let held = Held::new("gate", "Original");
    let driver: Arc<dyn ProviderDriver> = held.clone();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::clone(&driver));
    let runtime = Runtime::new(Store::open_in_memory().await.unwrap(), providers.clone())
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = project(&runtime).await;
    let (thread_id, run_id) = open_thread(&runtime, &project_id, "gate", "stop early").await;
    wait_until(&held.progress, || held.starts.load(Ordering::SeqCst) == 1).await;
    assert_eq!(held.interrupts.load(Ordering::SeqCst), 0);

    assert!(providers.unregister("gate"));
    runtime
        .interrupt_run(thread_id.clone(), run_id.clone())
        .await
        .unwrap();
    wait_for_run_status(&mut events, &run_id, RunStatus::Interrupting).await;
    assert_eq!(
        held.interrupts.load(Ordering::SeqCst),
        0,
        "stop is queued only once the provider has reported the turn"
    );

    held.release_start();
    wait_until(&held.progress, || {
        held.interrupts.load(Ordering::SeqCst) == 1
    })
    .await;
    wait_for_run_status(&mut events, &run_id, RunStatus::Interrupted).await;
    wait_until(&held.progress, || held.closed(&thread_id)).await;
    assert_eq!(held.starts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn replacing_the_driver_mid_turn_keeps_the_old_session_until_the_turn_ends() {
    let original = Held::new("gate", "Original");
    let replacement = Held::new("gate", "Replacement");
    let original_driver: Arc<dyn ProviderDriver> = original.clone();
    let replacement_driver: Arc<dyn ProviderDriver> = replacement.clone();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::clone(&original_driver));
    let runtime = Runtime::new(Store::open_in_memory().await.unwrap(), providers.clone())
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = project(&runtime).await;
    let (thread_id, run_id) = open_thread(&runtime, &project_id, "gate", "replace me").await;
    original.release_start();
    wait_for_run_status(&mut events, &run_id, RunStatus::Running).await;

    providers.register(Arc::clone(&replacement_driver));
    assert!(providers.is_current("gate", &replacement_driver));
    assert!(!providers.is_current("gate", &original_driver));
    assert_eq!(
        runtime
            .providers()
            .iter()
            .find(|item| item.instance_id == "gate")
            .unwrap()
            .display_name,
        "Replacement"
    );

    runtime
        .interrupt_run(thread_id.clone(), run_id.clone())
        .await
        .unwrap();
    wait_until(&original.progress, || {
        original.interrupts.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(replacement.interrupts.load(Ordering::SeqCst), 0);
    wait_for_run_status(&mut events, &run_id, RunStatus::Interrupted).await;
    wait_until(&original.progress, || original.closed(&thread_id)).await;
    assert_eq!(replacement.close_count(), 0);
    assert_eq!(original.starts.load(Ordering::SeqCst), 1);

    replacement.release_start();
    replacement.finish_all();
    let (next, next_run) = open_thread(&runtime, &project_id, "gate", "next turn").await;
    wait_for_run_status(&mut events, &next_run, RunStatus::Completed).await;
    assert_eq!(replacement.starts.load(Ordering::SeqCst), 1);
    assert_eq!(original.starts.load(Ordering::SeqCst), 1);
    assert!(!original.closed(&next));
    let _ = next;
}

#[tokio::test(flavor = "current_thread")]
async fn a_current_driver_is_not_closed_when_its_turn_ends() {
    let held = Held::new("gate", "Original");
    let driver: Arc<dyn ProviderDriver> = held.clone();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::clone(&driver));
    let runtime = Runtime::new(Store::open_in_memory().await.unwrap(), providers.clone())
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = project(&runtime).await;
    let (thread_id, run_id) = open_thread(&runtime, &project_id, "gate", "keep the session").await;
    held.release_start();
    wait_for_run_status(&mut events, &run_id, RunStatus::Running).await;
    assert!(providers.is_current("gate", &driver));
    assert_eq!(held.close_count(), 0);

    held.finish_all();
    wait_for_run_status(&mut events, &run_id, RunStatus::Completed).await;
    wait_until(&held.progress, || held.exits.load(Ordering::SeqCst) >= 1).await;
    assert_eq!(held.close_count(), 0);
    assert!(providers.is_current("gate", &driver));
    assert!(!held.closed(&thread_id));

    held.finish_all.store(false, Ordering::SeqCst);
    held.release_start();
    let (_again, again_run) = open_thread(&runtime, &project_id, "gate", "second turn").await;
    wait_until(&held.progress, || held.starts.load(Ordering::SeqCst) == 2).await;
    held.finish_all();
    wait_for_run_status(&mut events, &again_run, RunStatus::Completed).await;
    wait_until(&held.progress, || held.starts.load(Ordering::SeqCst) == 2).await;
    assert_eq!(held.close_count(), 0);
}

#[tokio::test]
async fn a_missing_provider_fails_the_turn_without_starting_one() {
    let runtime = Runtime::new(
        Store::open_in_memory().await.unwrap(),
        ProviderRegistry::default(),
    )
    .await
    .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = project(&runtime).await;
    let (thread_id, run_id) = open_thread(&runtime, &project_id, "ghost", "nobody home").await;
    wait_for_run_status(&mut events, &run_id, RunStatus::Failed).await;
    let state = runtime.load_thread(thread_id.clone()).await.unwrap();
    let error = state.runs[0].error.as_deref().unwrap();
    assert!(error.contains("not registered"));
    assert!(!error.contains("secret"));

    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "follow up".into(),
        })
        .await
        .unwrap();
    let queued = runtime.load_thread(thread_id.clone()).await.unwrap();
    let follow_id = queued
        .runs
        .iter()
        .find(|run| run.id != run_id)
        .expect("follow-up run")
        .id
        .clone();
    wait_for_run_status(&mut events, &follow_id, RunStatus::Failed).await;
    let settled = runtime.load_thread(thread_id).await.unwrap();
    let follow = settled
        .runs
        .iter()
        .find(|run| run.id == follow_id)
        .expect("settled follow-up run");
    assert_eq!(follow.status, RunStatus::Failed);
    let error = follow.error.as_deref().unwrap();
    assert!(error.contains("not registered"));
    assert!(!error.contains("secret"));
}

#[tokio::test]
async fn two_live_turns_keep_their_own_sessions_after_disable() {
    let held = Held::new("gate", "Shared");
    let driver: Arc<dyn ProviderDriver> = held.clone();
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::clone(&driver));
    let runtime = Runtime::new(Store::open_in_memory().await.unwrap(), providers.clone())
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let project_id = project(&runtime).await;
    let (first, first_run) = open_thread(&runtime, &project_id, "gate", "first").await;
    let (second, second_run) = open_thread(&runtime, &project_id, "gate", "second").await;
    held.release_start();
    wait_for_run_status(&mut events, &first_run, RunStatus::Running).await;
    wait_for_run_status(&mut events, &second_run, RunStatus::Running).await;
    assert_eq!(held.starts.load(Ordering::SeqCst), 2);

    assert!(providers.unregister("gate"));
    runtime
        .interrupt_run(first.clone(), first_run.clone())
        .await
        .unwrap();
    wait_for_run_status(&mut events, &first_run, RunStatus::Interrupted).await;
    wait_until(&held.progress, || held.closed(&first)).await;
    assert!(!held.closed(&second));
    assert_eq!(
        runtime.load_thread(second.clone()).await.unwrap().runs[0].status,
        RunStatus::Running
    );
    assert_eq!(held.interrupts.load(Ordering::SeqCst), 1);

    held.finish_all();
    wait_for_run_status(&mut events, &second_run, RunStatus::Completed).await;
    wait_until(&held.progress, || held.closed(&second)).await;
    assert_eq!(held.close_count(), 2);
    assert_eq!(held.starts.load(Ordering::SeqCst), 2);
}
