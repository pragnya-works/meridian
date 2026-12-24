use meridian_core::domain::RuntimeMode;
use serde_json::{Value, json};

const ACCESS: [RuntimeMode; 4] = [
    RuntimeMode::ApprovalRequired,
    RuntimeMode::AutoAcceptEdits,
    RuntimeMode::Auto,
    RuntimeMode::FullAccess,
];

pub(super) fn tool_definitions(max_access: &RuntimeMode) -> Value {
    let allowed = ACCESS
        .iter()
        .filter(|mode| !mode.exceeds(Some(max_access)))
        .collect::<Vec<_>>();
    json!([
        {
            "name": "meridian_project_create",
            "description": "Create a Meridian project rooted at a workspace directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "workspaceRoot": { "type": "string", "description": "Absolute workspace path" }
                },
                "required": ["title", "workspaceRoot"]
            }
        },
        {
            "name": "meridian_thread_create",
            "description": "Create an agent thread in a project, optionally with an initial prompt.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "title": { "type": "string" },
                    "providerInstanceId": { "type": "string" },
                    "model": { "type": "string" },
                    "runtimeMode": {
                        "type": "string",
                        "enum": allowed,
                        "description": "What the agent may do without asking the user. Defaults to the most this connection allows."
                    },
                    "initialMessage": { "type": "string" }
                },
                "required": ["projectId", "title"]
            }
        },
        {
            "name": "meridian_thread_list",
            "description": "List Meridian threads.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "meridian_thread_read",
            "description": "Read the projected state of a thread, including messages, runs, and activity.",
            "inputSchema": {
                "type": "object",
                "properties": { "threadId": { "type": "string" } },
                "required": ["threadId"]
            }
        },
        {
            "name": "meridian_message_send",
            "description": "Send a user message to a thread. When wait is true, wait for the run to reach a terminal state, up to 45 seconds.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "threadId": { "type": "string" },
                    "text": { "type": "string" },
                    "wait": { "type": "boolean" },
                    "timeoutMs": { "type": "number", "maximum": 45000 }
                },
                "required": ["threadId", "text"]
            }
        },
        {
            "name": "meridian_message_steer",
            "description": "Send a user message into a running turn so the agent changes course without starting over. If the agent cannot take it now, the message is queued as the next turn.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "threadId": { "type": "string" },
                    "runId": { "type": "string", "description": "The running turn to steer" },
                    "text": { "type": "string" }
                },
                "required": ["threadId", "runId", "text"]
            }
        },
        {
            "name": "meridian_queue_steer",
            "description": "Send a queued message into the running turn now instead of waiting for it to finish.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "threadId": { "type": "string" },
                    "runId": { "type": "string", "description": "The queued message's run" },
                    "targetRunId": { "type": "string", "description": "The running turn to steer" }
                },
                "required": ["threadId", "runId", "targetRunId"]
            }
        },
        {
            "name": "meridian_run_interrupt",
            "description": "Interrupt a running turn or cancel a queued message.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "threadId": { "type": "string" },
                    "runId": { "type": "string" }
                },
                "required": ["threadId", "runId"]
            }
        },
        {
            "name": "meridian_queue_edit",
            "description": "Replace the text of a queued message before it is sent to the agent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "threadId": { "type": "string" },
                    "runId": { "type": "string" },
                    "text": { "type": "string" }
                },
                "required": ["threadId", "runId", "text"]
            }
        },
        {
            "name": "meridian_queue_resume",
            "description": "Resume a thread's paused queue.",
            "inputSchema": {
                "type": "object",
                "properties": { "threadId": { "type": "string" } },
                "required": ["threadId"]
            }
        }
    ])
}
