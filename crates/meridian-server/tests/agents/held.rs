use async_trait::async_trait;
use meridian_core::domain::Message;
use meridian_core::ids::{RunId, ThreadId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{
    ProviderAttachment, ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError,
    ProviderEvent, ProviderTurnRequest, SteerDelivery,
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, mpsc, watch};

struct Exit {
    pub(super) exits: Arc<AtomicUsize>,
    pub(super) progress: Arc<Notify>,
}

impl Drop for Exit {
    fn drop(&mut self) {
        self.exits.fetch_add(1, Ordering::SeqCst);
        self.progress.notify_waiters();
    }
}

pub(super) struct Held {
    pub(super) id: String,
    pub(super) display_name: String,
    pub(super) starts: AtomicUsize,
    pub(super) interrupts: AtomicUsize,
    pub(super) steers: AtomicUsize,
    closes: Mutex<Vec<ThreadId>>,
    pub(super) steered: Mutex<Vec<(RunId, String)>>,
    interrupted: Mutex<HashSet<RunId>>,
    pub(super) finish_all: AtomicBool,
    pub(super) progress: Arc<Notify>,
    pub(super) exits: Arc<AtomicUsize>,
    start_gate: watch::Sender<bool>,
    _start_keepalive: watch::Receiver<bool>,
}

impl Held {
    pub(super) fn new(id: &str, display_name: &str) -> Arc<Self> {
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

    pub(super) fn release_start(&self) {
        self.start_gate.send_replace(true);
    }

    pub(super) fn finish_all(&self) {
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

    pub(super) fn close_count(&self) -> usize {
        self.closes.lock().expect("closes").len()
    }

    pub(super) fn closed(&self, thread_id: &ThreadId) -> bool {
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
