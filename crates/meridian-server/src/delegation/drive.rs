use super::events::{Outcome, Report, row};
use super::turn::{Next, Post, Turn};
use super::{Delegation, Holder, raised};
use chrono::Utc;
use meridian_core::domain::{Message, MessageRole, MessageStatus, TurnItemStatus};
use meridian_core::ids::{MessageId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{
    ProviderDriver, ProviderError, ProviderEvent, ProviderTurnRequest, SteerDelivery,
};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, mpsc, oneshot, watch};
use tokio::time::{Duration, Instant};

const STOP_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) struct Agent {
    pub node: Option<TurnItemId>,
    pub driver: Arc<dyn ProviderDriver>,
    pub request: ProviderTurnRequest,
}

pub(super) struct Sink {
    pub report: Option<Report>,
    started: bool,
}

impl Sink {
    pub fn own() -> Self {
        Self {
            report: None,
            started: false,
        }
    }

    fn below(launch: TurnItemId) -> Self {
        Self {
            report: Some(Report::new(launch)),
            started: false,
        }
    }
}

async fn place(
    turn: &Turn,
    node: Option<&TurnItemId>,
    stop: &mut watch::Receiver<bool>,
) -> Option<Option<OwnedSemaphorePermit>> {
    let Some(launch) = node else {
        return Some(None);
    };
    let depth = turn.read(launch, |task| task.depth)?;
    let places = turn.slots.get(depth - 1)?.clone();
    tokio::select! {
        biased;
        () = raised(stop) => None,
        permit = places.acquire_owned() => permit.ok().map(Some),
    }
}

pub(super) async fn drive(
    delegation: &Delegation,
    turn: &Arc<Turn>,
    mut agent: Agent,
    mut stop: watch::Receiver<bool>,
    sink: &mut Sink,
) -> Result<Outcome, ProviderError> {
    let node = agent.node.clone();
    let holder = Holder::of(&agent.request.thread.id, agent.driver.as_ref());
    let stopped = || Outcome {
        status: match node {
            Some(_) => TerminalRunStatus::Cancelled,
            None => TerminalRunStatus::Interrupted,
        },
        error: None,
        answer: String::new(),
    };
    let mut taken: Vec<oneshot::Sender<SteerDelivery>> = Vec::new();
    loop {
        let Some(place) = place(turn, node.as_ref(), &mut stop).await else {
            return Ok(stopped());
        };
        if node.is_some() && *stop.borrow() {
            return Ok(stopped());
        }
        if let Some(launch) = &node {
            for post in turn.begin(launch) {
                agent.request.prompt.text.push_str("\n\n");
                agent.request.prompt.text.push_str(&post.text);
                taken.push(post.taken);
            }
            let working = turn.read(launch, |task| row(turn, task, TurnItemStatus::Streaming));
            if let Some(working) = working {
                turn.emit(working).await;
            }
        }
        delegation.admit(&holder, turn, node.clone());
        let ended = prompt(turn, &mut agent, &mut stop, sink, &mut taken).await;
        delegation.dismiss(&holder);
        drop(place);
        let outcome = ended?;
        if outcome.status != TerminalRunStatus::Completed {
            return Ok(outcome);
        }
        match turn.next(node.as_ref(), &mut stop).await {
            Next::Prompt {
                text,
                attachments,
                taken: senders,
            } => {
                follow_up(&mut agent.request, text);
                agent.request.attachments = attachments;
                taken = senders;
            }
            Next::Done => return Ok(outcome),
            Next::Stopped => return Ok(stopped()),
        }
    }
}

fn follow_up(request: &mut ProviderTurnRequest, text: String) {
    let now = Utc::now();
    request.prompt = Message {
        id: MessageId::new(),
        thread_id: request.thread.id.clone(),
        run_id: Some(request.run.id.clone()),
        role: MessageRole::User,
        text,
        attachments: vec![],
        status: MessageStatus::Completed,
        created_at: now,
        updated_at: now,
    };
    request.conversation.missed = None;
    request.conversation.catch_up = None;
}

async fn prompt(
    turn: &Arc<Turn>,
    agent: &mut Agent,
    stop: &mut watch::Receiver<bool>,
    sink: &mut Sink,
    taken: &mut Vec<oneshot::Sender<SteerDelivery>>,
) -> Result<Outcome, ProviderError> {
    let (sender, mut events) = mpsc::channel(256);
    let driver = agent.driver.clone();
    let thread_id = agent.request.thread.id.clone();
    let run_id = agent.request.run.id.clone();
    let run = driver.start_turn(agent.request.clone(), sender);
    tokio::pin!(run);
    let mut result = None;
    let mut finished = None;
    let mut open = true;
    let mut stopping = false;
    let mut give_up = None;
    let asked = stop.clone();
    let interrupt = || {
        let driver = driver.clone();
        let (thread_id, run_id) = (thread_id.clone(), run_id.clone());
        tokio::spawn(async move {
            if let Err(error) = driver.interrupt_turn(thread_id, run_id).await {
                tracing::warn!(%error, "could not interrupt an agent");
            }
        });
    };
    while open || result.is_none() {
        tokio::select! {
            biased;
            event = events.recv(), if open => match event {
                None => open = false,
                Some(ProviderEvent::TurnFinished { status, error, .. }) => {
                    finished = Some((status, error));
                }
                Some(event) => {
                    if let ProviderEvent::TurnStarted { .. } = event {
                        for sender in taken.drain(..) {
                            let _ = sender.send(SteerDelivery::Accepted);
                        }
                        if *asked.borrow() {
                            interrupt();
                        }
                    }
                    if let ProviderEvent::SessionBound { session_id, .. } = &event {
                        agent.request.conversation.session_id = Some(session_id.clone());
                    }
                    forward(turn, sink, event).await;
                }
            },
            ended = &mut run, if result.is_none() => result = Some(ended),
            () = raised(stop), if !stopping => {
                stopping = true;
                if agent.node.is_some() {
                    interrupt();
                    give_up = Some(Instant::now() + STOP_TIMEOUT);
                }
            }
            () = tokio::time::sleep_until(give_up.unwrap_or_else(Instant::now)),
                if give_up.is_some() => break,
        }
    }
    let answer = sink.report.as_ref().map(Report::answer).unwrap_or_default();
    if agent.node.is_some() && stopping {
        return Ok(Outcome {
            answer,
            ..Outcome::stopped()
        });
    }
    result.unwrap_or(Ok(()))?;
    let (status, error) = finished.ok_or_else(|| {
        ProviderError::Runtime("Agent ended without reporting a turn outcome.".into())
    })?;
    Ok(Outcome {
        status,
        error,
        answer,
    })
}

async fn forward(turn: &Turn, sink: &mut Sink, event: ProviderEvent) {
    match &mut sink.report {
        Some(report) => {
            if let Some(event) = report.translate(turn, event) {
                turn.emit(event).await;
            }
        }
        None => {
            if let ProviderEvent::TurnStarted { .. } = event
                && std::mem::replace(&mut sink.started, true)
            {
                return;
            }
            turn.emit(event).await;
        }
    }
}

pub(super) fn spawn(delegation: Delegation, turn: Arc<Turn>, launch: TurnItemId) {
    let work = tokio::spawn(run_task(delegation, turn.clone(), launch.clone()));
    tokio::spawn(async move {
        if work.await.is_err() {
            let outcome = Outcome::failed("Meridian lost track of this sub-agent.");
            finish(&turn, &launch, outcome).await;
        }
    });
}

async fn run_task(delegation: Delegation, turn: Arc<Turn>, launch: TurnItemId) {
    let Some(agent) = super::calls::sub_agent(&delegation, &turn, &launch) else {
        return;
    };
    let Some(stop) = turn.read(&launch, |task| task.stop.subscribe()) else {
        return;
    };
    let driver = agent.driver.clone();
    let holder = Holder::of(&agent.request.thread.id, driver.as_ref());
    let mut sink = Sink::below(launch.clone());
    let mut outcome = match drive(&delegation, &turn, agent, stop, &mut sink).await {
        Ok(outcome) => outcome,
        Err(error) => Outcome::failed(error.to_string()),
    };
    if let Some(report) = &sink.report {
        outcome.answer = report.answer();
    }
    if outcome.status != TerminalRunStatus::Completed {
        turn.stop_task(&launch);
    }
    turn.settled(Some(&launch)).await;
    if let Err(error) = driver.close_thread(holder.thread_id.clone()).await {
        tracing::warn!(%error, "could not close a sub-agent's session");
    }
    delegation.revoke(&holder);
    if let Some(report) = &mut sink.report {
        for event in report.settle(&turn, &outcome) {
            turn.emit(event).await;
        }
    }
    finish(&turn, &launch, outcome).await;
}

async fn finish(turn: &Turn, launch: &TurnItemId, outcome: Outcome) {
    let status = match outcome.status {
        TerminalRunStatus::Completed => TurnItemStatus::Completed,
        TerminalRunStatus::Failed => TurnItemStatus::Failed,
        TerminalRunStatus::Cancelled | TerminalRunStatus::Interrupted => TurnItemStatus::Cancelled,
    };
    if let Some(ended) = turn.read(launch, |task| row(turn, task, status)) {
        turn.emit(ended).await;
    }
    turn.end(launch, outcome);
}

pub(super) async fn tell(
    turn: &Turn,
    launch: &TurnItemId,
    text: &str,
) -> Result<SteerDelivery, ProviderError> {
    let Some((driver, thread_id, run_id, over)) = turn.read(launch, |task| {
        let over = task.outcome.is_some() || *task.stop.borrow();
        let driver = task.driver.clone();
        (driver, task.thread_id.clone(), task.run_id.clone(), over)
    }) else {
        return Ok(SteerDelivery::Unavailable);
    };
    if over {
        return Ok(SteerDelivery::Unavailable);
    }
    let (taken, delivered) = oneshot::channel();
    let post = Post {
        text: text.to_owned(),
        attachments: vec![],
        taken,
    };
    let Err(post) = turn.post_ahead(launch, post) else {
        return Ok(delivered.await.unwrap_or(SteerDelivery::Unavailable));
    };
    let now = Utc::now();
    let message = Message {
        id: MessageId::new(),
        thread_id: thread_id.clone(),
        run_id: Some(run_id.clone()),
        role: MessageRole::User,
        text: text.to_owned(),
        attachments: vec![],
        status: MessageStatus::Completed,
        created_at: now,
        updated_at: now,
    };
    let steered = driver
        .steer_turn(&thread_id, &run_id, &message, &[])
        .await?;
    if steered == SteerDelivery::Accepted {
        return Ok(steered);
    }
    if turn.post(Some(launch), post).is_err() {
        return Ok(SteerDelivery::Unavailable);
    }
    Ok(delivered.await.unwrap_or(SteerDelivery::Unavailable))
}
