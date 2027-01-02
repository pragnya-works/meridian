use super::{SESSION, record, reply, write};
use serde_json::{Value, json};

const PARENT_ASK: u64 = 9001;
const CHILD_ASK: u64 = 9002;

#[derive(Default)]
pub struct Turns {
    prompt: Value,
    kind: String,
    count: u64,
    children: Vec<String>,
    owes_late_reply: bool,
}

fn notify(method: &str, params: Value) {
    write(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
}

fn update(session: &str, prompt: &str, update: Value) {
    notify(
        "session/update",
        json!({ "sessionId": session, "update": update,
            "_meta": { "promptId": prompt, "totalTokens": 4321 } }),
    );
}

fn say(session: &str, prompt: &str, text: &str) {
    update(
        session,
        prompt,
        json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }),
    );
}

fn session_note(update: Value) {
    notify(
        "_x.ai/session_notification",
        json!({ "sessionId": SESSION, "update": update }),
    );
}

fn running(prompt: Option<&str>) {
    notify(
        "_x.ai/queue/changed",
        json!({ "sessionId": SESSION, "entries": [], "runningPromptId": prompt }),
    );
}

fn ask(id: u64, method: &str, params: Value) {
    write(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
}

fn permission(id: u64, session: &str, call: &str, kind: &str, input: Value) {
    let options = json!([
        { "optionId": "always-allow", "kind": "allow_always", "name": "Yes, and don't ask again" },
        { "optionId": "allow-once", "kind": "allow_once", "name": "Yes" },
        { "optionId": "reject-once", "kind": "reject_once", "name": "No" },
    ]);
    ask(
        id,
        "session/request_permission",
        json!({ "sessionId": session, "options": options,
            "toolCall": { "toolCallId": call, "title": format!("Run {kind}"), "kind": kind, "rawInput": input } }),
    );
}

fn spawned(child: &str, description: &str) {
    session_note(
        json!({ "sessionUpdate": "subagent_spawned", "subagent_id": format!("id-{child}"),
        "child_session_id": child, "description": description, "agentAddress": format!("aa-{child}") }),
    );
}

fn finished(child: &str, status: &str, will_wake: bool) {
    session_note(
        json!({ "sessionUpdate": "subagent_finished", "child_session_id": child,
        "status": status, "will_wake": will_wake }),
    );
}

impl Turns {
    fn finish(&mut self, reason: &str) {
        if self.prompt.is_null() {
            return;
        }
        let id = std::mem::take(&mut self.prompt);
        reply(
            &id,
            json!({ "stopReason": reason, "_meta": { "totalTokens": 4321 } }),
        );
    }

    fn follow_up(&mut self, child: &str) {
        let wake = format!("subagent-completed-{child}");
        running(Some(&wake));
        say(SESSION, &wake, "follow-up: the sub-agent is done");
        session_note(json!({ "sessionUpdate": "turn_completed", "prompt_id": wake }));
        running(None);
    }

    pub fn prompt(&mut self, id: Value, params: &Value) {
        self.count += 1;
        self.prompt = id;
        let text = params["prompt"][0]["text"].as_str().unwrap_or_default();
        let kind = text
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        let argument = text.split_once(' ').map_or("", |(_, rest)| rest);
        self.kind = kind.clone();
        let turn = format!("prompt-{}", self.count);
        match kind.as_str() {
            "command" => permission(
                PARENT_ASK,
                SESSION,
                "c1",
                "execute",
                json!({ "command": argument }),
            ),
            "edit" => permission(
                PARENT_ASK,
                SESSION,
                "e1",
                "edit",
                json!({ "file_path": argument }),
            ),
            "question" => ask(
                PARENT_ASK,
                "_x.ai/ask_user_question",
                json!({ "sessionId": SESSION, "toolCallId": "q1", "mode": "default", "questions": [
                    { "question": "Pick a color?", "options": [
                        { "label": "Red", "description": "r" }, { "label": "Blue", "description": "b" }] },
                    { "question": "Pick sizes?", "multiSelect": true, "options": [
                        { "label": "S", "description": "s" }, { "label": "L", "description": "l" }] },
                    { "question": "Pick a color?", "options": [{ "label": "Green", "description": "g" }] },
                ] }),
            ),
            "plan" => ask(
                PARENT_ASK,
                "_x.ai/exit_plan_mode",
                json!({ "sessionId": SESSION, "toolCallId": "p1", "planContent": "# The plan" }),
            ),
            "background" => {
                let children: Vec<String> =
                    argument.split_whitespace().map(str::to_owned).collect();
                for child in &children {
                    update(
                        SESSION,
                        &turn,
                        json!({ "sessionUpdate": "tool_call", "toolCallId": format!("spawn-{child}"),
                        "title": "spawn_subagent", "status": "completed",
                        "rawInput": { "description": child },
                        "_meta": { "x.ai/tool": { "name": "spawn_subagent" } } }),
                    );
                    spawned(child, child);
                }
                say(SESSION, &turn, "started in the background");
                self.children = children.clone();
                self.finish("end_turn");
                if let Some(child) = children.first() {
                    update(
                        child,
                        "child",
                        json!({ "sessionUpdate": "tool_call", "toolCallId": "child-call",
                        "title": "run_terminal_command", "status": "pending" }),
                    );
                    permission(
                        CHILD_ASK,
                        SESSION,
                        "child-call",
                        "execute",
                        json!({ "command": "echo child" }),
                    );
                }
            }
            "waiting" => {
                self.children = argument.split_whitespace().map(str::to_owned).collect();
                for child in &self.children {
                    spawned(child, child);
                }
                say(SESSION, &turn, "sub-agents are working");
            }
            "late" => {
                say(SESSION, &turn, "server started");
                self.owes_late_reply = true;
                self.finish("end_turn");
            }
            "retry" => session_note(json!({ "sessionUpdate": "retry_state", "type": "retrying",
                "attempt": 1, "max_retries": 50, "reason": "API error (status 500)" })),
            "fail" => {
                let id = std::mem::take(&mut self.prompt);
                write(json!({ "jsonrpc": "2.0", "id": id, "error": {
                    "code": -32603, "message": "Internal error",
                    "data": { "message": "Unauthorized (401): Incorrect API key" } } }));
            }
            "crash" => std::process::exit(3),
            "flood" => {
                for index in 0..argument.parse().unwrap_or(0_usize) {
                    say(SESSION, &turn, &format!("{index};"));
                }
                self.finish("end_turn");
            }
            "big" => {
                say(SESSION, &turn, &"b".repeat(argument.parse().unwrap_or(0)));
                self.finish("end_turn");
            }
            "questions" => {
                for index in 0..argument.parse().unwrap_or(0_u64) {
                    ask(
                        100 + index,
                        "_x.ai/ask_user_question",
                        json!({ "sessionId": SESSION,
                        "toolCallId": format!("q{index}"), "mode": "default", "questions": [
                            { "question": format!("Question {index}?"), "options": [
                                { "label": "Yes", "description": "y" }] }] }),
                    );
                }
            }
            "split" => {
                say(SESSION, &turn, "one ");
                notify(
                    "session/update",
                    json!({ "sessionId": SESSION,
                    "update": { "sessionUpdate": "session_info_update" } }),
                );
                say(SESSION, &turn, "reply");
                self.finish("end_turn");
            }
            _ => {
                say(SESSION, &turn, &format!("echo: {text}"));
                self.finish("end_turn");
            }
        }
    }

    pub fn answered(&mut self, response: &Value) {
        let id = response["id"].as_u64();
        let answer = response
            .get("result")
            .cloned()
            .unwrap_or_else(|| response["error"].clone());
        let turn = format!("prompt-{}", self.count);
        if id == Some(CHILD_ASK) {
            record(&json!({ "childAnswer": answer }));
            let children = std::mem::take(&mut self.children);
            for child in &children {
                say(child, "child", "child finished");
                finished(child, "completed", true);
            }
            if let Some(child) = children.last() {
                self.follow_up(child);
            }
            return;
        }
        if id != Some(PARENT_ASK) {
            return;
        }
        if self.kind == "plan" && answer["outcome"] == "approved" {
            update(
                SESSION,
                &turn,
                json!({ "sessionUpdate": "current_mode_update", "currentModeId": "default" }),
            );
        }
        say(SESSION, &turn, &format!("answer: {answer}"));
        self.finish("end_turn");
    }

    pub fn before_prompt(&mut self) {
        if std::mem::take(&mut self.owes_late_reply) {
            say(
                SESSION,
                "task-completed-1",
                "the background command finished. ",
            );
        }
    }

    pub fn cancel(&mut self) {
        self.finish("cancelled");
    }

    pub fn stop_child(&mut self, subagent: &str) {
        let child = subagent.trim_start_matches("id-").to_owned();
        finished(&child, "cancelled", false);
        self.children.retain(|other| other != &child);
        if self.children.is_empty() {
            self.finish("end_turn");
        }
    }

    pub fn message_child(&mut self, params: &Value) {
        let child = params["agentAddress"]
            .as_str()
            .unwrap_or_default()
            .trim_start_matches("aa-")
            .to_owned();
        let text = params["content"][0]["text"].as_str().unwrap_or_default();
        say(&child, "child", &format!("got: {text}"));
    }
}
