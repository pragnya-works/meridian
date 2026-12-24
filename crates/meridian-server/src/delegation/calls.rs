//! The tools an agent is offered, and what a call to one does.

use super::drive::{self, Agent};
use super::events::row;
use super::turn::{NewTask, Turn};
use super::{Delegation, MAX_DEPTH};
use chrono::Utc;
use meridian_core::domain::{
    Message, MessageRole, MessageStatus, ModelSelection, Run, RunStatus, TurnItemStatus,
};
use meridian_core::handoff::Conversation;
use meridian_core::ids::{MessageId, ThreadId, TurnItemId};
use serde_json::{Value, json};
use std::sync::Arc;

/// What one sub-agent may be asked to do.
const TASK_BYTES: usize = 32 * 1024;
const TITLE_CHARS: usize = 80;

/// The tools, with the agents a task can be given to.
pub(super) fn tools(agents: &[String]) -> Value {
    let id = json!({
        "type": "object",
        "properties": {"task_id": {"type": "string"}},
        "required": ["task_id"],
    });
    json!([
        {
            "name": "delegate_task",
            "description": "Start a sub-agent that works on a task of its own, in this folder, \
                with your permissions. Returns at once. Start as many as the work splits into. \
                When your reply ends, their results are sent to you as your next message, so \
                never wait or poll for them. A sub-agent sees nothing of this conversation: \
                give it everything it needs in `task`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "A few words naming the task."},
                    "task": {"type": "string", "description": "What to do and what to report."},
                    "agent": {
                        "type": "string",
                        "enum": agents,
                        "description": "Another agent to give the task to. Leave out for your own kind.",
                    },
                },
                "required": ["task"],
            },
        },
        {
            "name": "task_status",
            "description": "Read one sub-agent you started. Its result is sent to you anyway.",
            "inputSchema": id,
        },
        {
            "name": "cancel_task",
            "description": "Stop one sub-agent you started, and those it started.",
            "inputSchema": id,
        },
    ])
}

/// Runs the tool `name` for the agent of `thread_id`.
pub(super) async fn call(
    delegation: &Delegation,
    thread_id: &ThreadId,
    name: &str,
    arguments: &Value,
) -> Result<String, String> {
    let (turn, node) = delegation
        .caller(thread_id)
        .ok_or("Sub-agents can only be used while Meridian is running your turn.")?;
    match name {
        "delegate_task" => delegate(delegation, turn, node, arguments).await,
        "task_status" => {
            let launch = started(&turn, node.as_ref(), arguments)?;
            turn.status(&launch)
                .ok_or_else(|| "That sub-agent is gone.".to_owned())
        }
        "cancel_task" => {
            let launch = started(&turn, node.as_ref(), arguments)?;
            Ok(if turn.stop_task(&launch) {
                "It is being stopped.".to_owned()
            } else {
                "It is over already.".to_owned()
            })
        }
        other => Err(format!("There is no tool named {other}.")),
    }
}

/// The sub-agent of `node` that the call names.
fn started(
    turn: &Turn,
    node: Option<&TurnItemId>,
    arguments: &Value,
) -> Result<TurnItemId, String> {
    let id = arguments["task_id"].as_str().unwrap_or_default();
    turn.started_by(node, id)
        .ok_or_else(|| format!("You have no sub-agent with the task_id `{id}`."))
}

fn text<'a>(arguments: &'a Value, name: &str) -> Option<&'a str> {
    let value = arguments[name].as_str()?.trim();
    (!value.is_empty()).then_some(value)
}

async fn delegate(
    delegation: &Delegation,
    turn: Arc<Turn>,
    node: Option<TurnItemId>,
    arguments: &Value,
) -> Result<String, String> {
    let brief = text(arguments, "task").ok_or("`task` must say what to do.")?;
    if brief.len() > TASK_BYTES {
        return Err(format!("`task` must be at most {TASK_BYTES} bytes."));
    }
    let title = text(arguments, "title")
        .unwrap_or_else(|| brief.lines().next().unwrap_or(brief))
        .chars()
        .take(TITLE_CHARS)
        .collect();
    let driver = match text(arguments, "agent") {
        Some(agent) => delegation
            .agent(agent)
            .ok_or_else(|| format!("There is no agent named `{agent}`."))?,
        None => match &node {
            Some(launch) => turn
                .read(launch, |task| task.driver.clone())
                .ok_or("The sub-agent that asked is gone.")?,
            None => turn.driver.clone(),
        },
    };
    let (launch, id) = turn.add(NewTask {
        parent: node,
        title,
        brief: brief.to_owned(),
        agent: driver.instance_id().to_owned(),
        driver,
    })?;
    if let Some(queued) = turn.read(&launch, |task| row(&turn, task, TurnItemStatus::Pending)) {
        turn.emit(queued).await;
    }
    drive::spawn(delegation.clone(), turn, launch);
    Ok(format!(
        "Started sub-agent {id}. When your reply ends, its result is sent to you. Do not wait or poll for it."
    ))
}

/// What the sub-agent behind `launch` is run with: the thread's own request,
/// so it works in the same folder and never with more access.
pub(super) fn sub_agent(
    delegation: &Delegation,
    turn: &Turn,
    launch: &TurnItemId,
) -> Option<Agent> {
    turn.read(launch, |task| {
        let now = Utc::now();
        let mut request = turn.template.clone();
        request.thread.id = task.thread_id.clone();
        request.thread.title.clone_from(&task.title);
        request.thread.context_usage = None;
        if task.agent != turn.driver.instance_id() {
            request.thread.model_selection = ModelSelection {
                provider_instance_id: task.agent.clone(),
                model: None,
                options: Default::default(),
            };
        }
        let message_id = MessageId::new();
        request.run = Run {
            id: task.run_id.clone(),
            thread_id: task.thread_id.clone(),
            ordinal: 1,
            status: RunStatus::Preparing,
            trigger_message_id: Some(message_id.clone()),
            root_node_id: None,
            created_at: now,
            started_at: None,
            completed_at: None,
            error: None,
            metadata: Default::default(),
        };
        request.prompt = Message {
            id: message_id,
            thread_id: task.thread_id.clone(),
            run_id: Some(task.run_id.clone()),
            role: MessageRole::User,
            text: format!(
                "{}\n\n(Another agent gave you this task. End with a reply that states the result.)",
                task.brief
            ),
            attachments: vec![],
            status: MessageStatus::Completed,
            created_at: now,
            updated_at: now,
        };
        // It may read the files the user attached, which the task can name.
        let mut files = turn.template.conversation.files.clone();
        files.extend(turn.template.attachments.iter().map(|file| file.path.clone()));
        request.conversation = Conversation {
            files,
            ..Conversation::default()
        };
        request.attachments = vec![];
        request.tool_servers = if task.depth < MAX_DEPTH {
            vec![delegation.tool_server(&task.thread_id)]
        } else {
            vec![]
        };
        Agent {
            node: Some(launch.clone()),
            driver: task.driver.clone(),
            request,
        }
    })
}
