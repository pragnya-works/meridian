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

const RESULT_BYTES: usize = 16 * 1024;

pub(super) struct Post {
    pub text: String,
    pub attachments: Vec<ProviderAttachment>,
    pub taken: oneshot::Sender<SteerDelivery>,
}

pub(super) struct Task {
    pub id: String,
    pub launch: TurnItemId,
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
    begun: bool,
    pub outcome: Option<Outcome>,
    reported: bool,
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
    tasks: Vec<Task>,
    inbox: Vec<Post>,
    waiting: bool,
    closed: bool,
    owners: HashMap<TurnItemId, TurnItemId>,
}

pub(super) enum Next {
    Prompt {
        text: String,
        attachments: Vec<ProviderAttachment>,
        taken: Vec<oneshot::Sender<SteerDelivery>>,
    },
    Done,
    Stopped,
}

pub(super) enum Target {
    Task,
    Within {
        driver: Arc<dyn ProviderDriver>,
        thread_id: ThreadId,
        run_id: RunId,
    },
    Elsewhere,
}

pub(super) struct Turn {
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub template: ProviderTurnRequest,
    pub driver: Arc<dyn ProviderDriver>,
    events: Mutex<Option<mpsc::Sender<ProviderEvent>>>,
    pub stop: watch::Sender<bool>,
    state: Mutex<State>,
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

    pub async fn emit(&self, event: ProviderEvent) {
        let events = lock(&self.events).clone();
        if let Some(events) = events {
            let _ = events.send(event).await;
        }
    }

    pub fn close_events(&self) {
        lock(&self.events).take();
    }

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

    pub fn stop_all(&self) {
        let state = lock(&self.state);
        for task in &state.tasks {
            task.stop.send_replace(true);
        }
        self.changed.send_replace(());
    }

    pub fn end(&self, launch: &TurnItemId, outcome: Outcome) {
        let mut state = lock(&self.state);
        if let Some(task) = state.task_mut(launch) {
            task.outcome = Some(outcome);
            task.closed = true;
            task.inbox.clear();
        }
        drop(state);
        self.changed.send_replace(());
    }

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

    pub fn begin(&self, launch: &TurnItemId) -> Vec<Post> {
        let mut state = lock(&self.state);
        let Some(task) = state.task_mut(launch) else {
            return Vec::new();
        };
        task.begun = true;
        std::mem::take(&mut task.inbox)
    }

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

    fn is_below(&self, task: &Task, launch: &TurnItemId) -> bool {
        std::iter::successors(Some(task), |task| self.task(task.parent.as_ref()?))
            .any(|task| task.launch == *launch)
    }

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
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
