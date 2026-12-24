//! What one turn knows about the sub-agents Meridian runs for it: who they
//! are, how far along, and what is on its way to each.

use super::events::Outcome;
use super::{MAX_DEPTH, MAX_TASKS, RUNNING_AT_DEPTH, raised};
use meridian_core::ids::{RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{
    ProviderAttachment, ProviderDriver, ProviderEvent, ProviderTurnRequest, SteerDelivery,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};

/// What a result may take up in the message that reports it.
const RESULT_BYTES: usize = 16 * 1024;

/// Input for an agent that cannot take it this instant.
pub(super) struct Post {
    pub text: String,
    pub attachments: Vec<ProviderAttachment>,
    /// Told once the agent gets it. Dropped when it never will.
    pub taken: oneshot::Sender<SteerDelivery>,
}

pub(super) struct Task {
    /// The name the agent that started it knows it by.
    pub id: String,
    pub launch: TurnItemId,
    /// The row of the sub-agent that started it, if one did.
    pub parent: Option<TurnItemId>,
    pub depth: usize,
    pub title: String,
    pub brief: String,
    pub agent: String,
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub driver: Arc<dyn ProviderDriver>,
    pub stop: watch::Sender<bool>,
    inbox: Vec<Post>,
    /// Its first prompt is on its way.
    begun: bool,
    /// How it ended, once it has.
    pub outcome: Option<Outcome>,
    /// Whether the agent that started it has been given that.
    reported: bool,
    /// It takes no further input.
    closed: bool,
}

pub(super) struct NewTask {
    pub parent: Option<TurnItemId>,
    pub title: String,
    pub brief: String,
    pub agent: String,
    pub driver: Arc<dyn ProviderDriver>,
}

#[derive(Default)]
struct State {
    /// In the order they were started.
    tasks: Vec<Task>,
    /// Input for the thread's own agent while it waits for its sub-agents.
    inbox: Vec<Post>,
    waiting: bool,
    closed: bool,
    /// Items that a sub-agent's own agent reported, by the sub-agent. A
    /// request about one goes to the driver that runs it.
    owners: HashMap<TurnItemId, TurnItemId>,
}

/// What an agent does once its prompt is over.
pub(super) enum Next {
    Prompt {
        text: String,
        attachments: Vec<ProviderAttachment>,
        taken: Vec<oneshot::Sender<SteerDelivery>>,
    },
    Done,
    Stopped,
}

/// Where a request about one row goes.
pub(super) enum Target {
    /// A sub-agent of Meridian's.
    Task,
    /// A sub-agent that the agent of a sub-agent of Meridian's runs itself.
    Within {
        driver: Arc<dyn ProviderDriver>,
        thread_id: ThreadId,
        run_id: RunId,
    },
    /// Anything else is the thread's own agent's.
    Elsewhere,
}

pub(super) struct Turn {
    pub thread_id: ThreadId,
    pub run_id: RunId,
    /// The thread's own request, which a sub-agent's is built from.
    pub template: ProviderTurnRequest,
    /// The thread's own driver.
    pub driver: Arc<dyn ProviderDriver>,
    events: Mutex<Option<mpsc::Sender<ProviderEvent>>>,
    pub stop: watch::Sender<bool>,
    state: Mutex<State>,
    /// Raised whenever a task ends or input arrives.
    changed: watch::Sender<()>,
    pub slots: [Arc<Semaphore>; MAX_DEPTH],
}

impl Turn {
    pub fn new(
        template: ProviderTurnRequest,
        driver: Arc<dyn ProviderDriver>,
        events: mpsc::Sender<ProviderEvent>,
        stop: watch::Sender<bool>,
    ) -> Self {
        Self {
            thread_id: template.thread.id.clone(),
            run_id: template.run.id.clone(),
            template,
            driver,
            events: Mutex::new(Some(events)),
            stop,
            state: Mutex::default(),
            changed: watch::Sender::default(),
            slots: RUNNING_AT_DEPTH.map(|places| Arc::new(Semaphore::new(places))),
        }
    }

    /// Adds to the turn's timeline. Nothing is added once the turn is over.
    pub async fn emit(&self, event: ProviderEvent) {
        let events = lock(&self.events).clone();
        if let Some(events) = events {
            // The receiver goes only when the app does.
            let _ = events.send(event).await;
        }
    }

    pub fn close_events(&self) {
        lock(&self.events).take();
    }

    /// Takes on a sub-agent, and returns its row and its name.
    pub fn add(&self, new: NewTask) -> Result<(TurnItemId, String), String> {
        let mut state = lock(&self.state);
        if *self.stop.borrow() {
            return Err("The turn is being stopped.".into());
        }
        if state.tasks.len() >= MAX_TASKS {
            return Err(format!(
                "This turn has started {MAX_TASKS} sub-agents, the most one turn may. Finish the work yourself."
            ));
        }
        let depth = match &new.parent {
            Some(parent) => {
                let parent = state
                    .task(parent)
                    .ok_or("The sub-agent that asked is gone.")?;
                if parent.outcome.is_some() || *parent.stop.borrow() {
                    return Err("The sub-agent that asked is being stopped.".into());
                }
                parent.depth + 1
            }
            None => 1,
        };
        if depth > MAX_DEPTH {
            return Err("A sub-agent this deep cannot start another.".into());
        }
        let launch = TurnItemId::new();
        let id = format!("t{}", state.tasks.len() + 1);
        state.tasks.push(Task {
            id: id.clone(),
            launch: launch.clone(),
            parent: new.parent,
            depth,
            title: new.title,
            brief: new.brief,
            agent: new.agent,
            thread_id: ThreadId::new(),
            run_id: RunId::new(),
            driver: new.driver,
            stop: watch::Sender::default(),
            inbox: Vec::new(),
            begun: false,
            outcome: None,
            reported: false,
            closed: false,
        });
        Ok((launch, id))
    }

    pub fn read<R>(&self, launch: &TurnItemId, read: impl FnOnce(&Task) -> R) -> Option<R> {
        lock(&self.state).task(launch).map(read)
    }

    /// The sub-agent that `node` calls `id`.
    pub fn started_by(&self, node: Option<&TurnItemId>, id: &str) -> Option<TurnItemId> {
        let state = lock(&self.state);
        let mut mine = state
            .tasks
            .iter()
            .filter(|task| task.parent.as_ref() == node);
        mine.find(|task| task.id == id)
            .map(|task| task.launch.clone())
    }

    pub fn owns(&self, item: TurnItemId, task: &TurnItemId) {
        lock(&self.state).owners.insert(item, task.clone());
    }

    pub fn target(&self, item: &TurnItemId) -> Target {
        let state = lock(&self.state);
        if state.task(item).is_some() {
            return Target::Task;
        }
        match state.owners.get(item).and_then(|owner| state.task(owner)) {
            Some(task) => Target::Within {
                driver: task.driver.clone(),
                thread_id: task.thread_id.clone(),
                run_id: task.run_id.clone(),
            },
            None => Target::Elsewhere,
        }
    }

    /// Stops a sub-agent and those below it. False when it is over already.
    pub fn stop_task(&self, launch: &TurnItemId) -> bool {
        let state = lock(&self.state);
        if state.task(launch).is_none_or(|task| task.outcome.is_some()) {
            return false;
        }
        for task in &state.tasks {
            if state.is_below(task, launch) {
                task.stop.send_replace(true);
            }
        }
        self.changed.send_replace(());
        true
    }

    /// Stops the turn's every sub-agent.
    pub fn stop_all(&self) {
        let state = lock(&self.state);
        for task in &state.tasks {
            task.stop.send_replace(true);
        }
        self.changed.send_replace(());
    }

    /// Records how a sub-agent ended.
    pub fn end(&self, launch: &TurnItemId, outcome: Outcome) {
        let mut state = lock(&self.state);
        if let Some(task) = state.task_mut(launch) {
            task.outcome = Some(outcome);
            task.closed = true;
            // Dropping them answers whoever sent them.
            task.inbox.clear();
        }
        drop(state);
        self.changed.send_replace(());
    }

    /// Waits until no sub-agent below `node` is left working.
    pub async fn settled(&self, node: Option<&TurnItemId>) {
        let mut changed = self.changed.subscribe();
        loop {
            let working = {
                let state = lock(&self.state);
                state.tasks.iter().any(|task| {
                    let below =
                        node.is_none_or(|node| task.launch != *node && state.is_below(task, node));
                    below && task.outcome.is_none()
                })
            };
            if !working || changed.changed().await.is_err() {
                return;
            }
        }
    }

    /// Hands `post` to the sub-agent `node`, or to the thread's own agent
    /// while it waits. It comes back when nobody is left to take it.
    pub fn post(&self, node: Option<&TurnItemId>, post: Post) -> Result<(), Post> {
        let mut state = lock(&self.state);
        let inbox = match node {
            Some(launch) => match state.task_mut(launch) {
                Some(task) if !task.closed && !*task.stop.borrow() => &mut task.inbox,
                _ => return Err(post),
            },
            None if state.waiting && !state.closed => &mut state.inbox,
            None => return Err(post),
        };
        inbox.push(post);
        drop(state);
        self.changed.send_replace(());
        Ok(())
    }

    /// Keeps `post` for a sub-agent that has not begun: it goes with what it
    /// was asked. Gives it back once the sub-agent has, or will not.
    pub fn post_ahead(&self, launch: &TurnItemId, post: Post) -> Result<(), Post> {
        let mut state = lock(&self.state);
        match state.task_mut(launch) {
            Some(task) if !task.begun && !task.closed && !*task.stop.borrow() => {
                task.inbox.push(post);
                Ok(())
            }
            _ => Err(post),
        }
    }

    /// Begins a prompt of a sub-agent, taking what was posted ahead of it.
    pub fn begin(&self, launch: &TurnItemId) -> Vec<Post> {
        let mut state = lock(&self.state);
        let Some(task) = state.task_mut(launch) else {
            return Vec::new();
        };
        task.begun = true;
        std::mem::take(&mut task.inbox)
    }

    /// Waits until the agent `node` has something to do, or nothing left.
    pub async fn next(&self, node: Option<&TurnItemId>, stop: &mut watch::Receiver<bool>) -> Next {
        let mut changed = self.changed.subscribe();
        loop {
            changed.borrow_and_update();
            if *stop.borrow() {
                return Next::Stopped;
            }
            if let Some(next) = lock(&self.state).next(node) {
                return next;
            }
            tokio::select! {
                result = changed.changed() => if result.is_err() {
                    return Next::Stopped;
                },
                () = raised(stop) => return Next::Stopped,
            }
        }
    }

    /// What an agent asks about one of its sub-agents. A finished one that it
    /// reads here is not reported to it again.
    pub fn status(&self, launch: &TurnItemId) -> Option<String> {
        let mut state = lock(&self.state);
        let task = state.task_mut(launch)?;
        Some(match &task.outcome {
            Some(_) => {
                task.reported = true;
                report(task)
            }
            None => format!("{} is still working: {}", task.id, task.title),
        })
    }
}

impl State {
    fn task(&self, launch: &TurnItemId) -> Option<&Task> {
        self.tasks.iter().find(|task| task.launch == *launch)
    }

    fn task_mut(&mut self, launch: &TurnItemId) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|task| task.launch == *launch)
    }

    /// Whether `task` is `launch` or was started below it.
    fn is_below(&self, task: &Task, launch: &TurnItemId) -> bool {
        // A task always follows the one that started it, so this walk ends.
        std::iter::successors(Some(task), |task| self.task(task.parent.as_ref()?))
            .any(|task| task.launch == *launch)
    }

    /// The next step of `node`, or `None` while it has to wait.
    fn next(&mut self, node: Option<&TurnItemId>) -> Option<Next> {
        let posts = match node {
            Some(launch) => std::mem::take(&mut self.task_mut(launch)?.inbox),
            None => std::mem::take(&mut self.inbox),
        };
        let mine = |task: &&Task| task.parent.as_ref() == node;
        let working = self
            .tasks
            .iter()
            .filter(mine)
            .any(|task| task.outcome.is_none());
        let unread = |task: &&Task| task.outcome.is_some() && !task.reported;
        let unread = self.tasks.iter().filter(mine).any(|task| unread(&task));
        // Results go together once the last is in, unless the user writes
        // first: then what is in goes along.
        let ready = !posts.is_empty() || (!working && unread);
        self.set_waiting(node, !ready && working);
        if !ready {
            if working {
                return None;
            }
            self.close(node);
            return Some(Next::Done);
        }
        let mut reports = Vec::new();
        let finished = self.tasks.iter_mut().filter(|task| {
            task.parent.as_ref() == node && task.outcome.is_some() && !task.reported
        });
        for task in finished {
            task.reported = true;
            reports.push(report(task));
        }
        let mut parts = Vec::new();
        let mut attachments = Vec::new();
        let mut taken = Vec::new();
        for post in posts {
            parts.push(post.text);
            attachments.extend(post.attachments);
            taken.push(post.taken);
        }
        if !reports.is_empty() {
            parts.push(format!(
                "These sub-agents of yours have finished. Use what they report to go on.\n\n{}",
                reports.join("\n\n")
            ));
        }
        Some(Next::Prompt {
            text: parts.join("\n\n"),
            attachments,
            taken,
        })
    }

    fn set_waiting(&mut self, node: Option<&TurnItemId>, waiting: bool) {
        if node.is_none() {
            self.waiting = waiting;
        }
    }

    fn close(&mut self, node: Option<&TurnItemId>) {
        match node {
            Some(launch) => {
                if let Some(task) = self.task_mut(launch) {
                    task.closed = true;
                }
            }
            None => self.closed = true,
        }
    }
}

/// A finished sub-agent, as its caller is told of it.
fn report(task: &Task) -> String {
    let Some(outcome) = &task.outcome else {
        return String::new();
    };
    let status = match outcome.status {
        TerminalRunStatus::Completed => "completed",
        TerminalRunStatus::Failed => "failed",
        TerminalRunStatus::Cancelled | TerminalRunStatus::Interrupted => {
            "stopped before it finished"
        }
    };
    let mut text = outcome.answer.trim();
    let mut cut = "";
    if text.len() > RESULT_BYTES {
        let mut end = RESULT_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text = &text[..end];
        cut = "\n[The rest of the result was too long to include.]";
    }
    let error = outcome.error.as_deref().unwrap_or_default();
    let body = [error, text].join("\n");
    format!(
        "<sub-agent id=\"{}\" status=\"{status}\">\nTask: {}\n{}{cut}\n</sub-agent>",
        task.id,
        task.title,
        body.trim()
    )
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // No change to these leaves them half made.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
