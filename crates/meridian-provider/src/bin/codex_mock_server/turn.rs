use super::{notify, reads};
use serde_json::{Value, json};

pub(super) struct Turn {
    pub(super) thread: String,
    pub(super) id: String,
    pub(super) suffix: String,
    pub(super) summarize: bool,
}

impl Turn {
    pub(super) fn params(&self, extra: Value) -> Value {
        let mut params = json!({ "threadId": self.thread, "turnId": self.id });
        if let (Some(params), Value::Object(extra)) = (params.as_object_mut(), extra) {
            params.extend(extra);
        }
        params
    }

    pub(super) fn started(&self) {
        notify(
            "turn/started",
            json!({ "threadId": self.thread, "turn": { "id": self.id, "status": "inProgress", "items": [] } }),
        );
    }

    pub(super) fn completed(&self, status: &str, error: Value) {
        notify(
            "turn/completed",
            json!({ "threadId": self.thread, "turn": {
                "id": self.id, "status": status, "error": error, "items": []
            }}),
        );
    }

    pub(super) fn message(&self, id: &str, text: &str) {
        notify(
            "item/started",
            self.params(json!({ "item": { "type": "agentMessage", "id": id, "text": "" } })),
        );
        let split = text.len().div_ceil(2);
        notify(
            "item/agentMessage/delta",
            self.params(json!({ "itemId": id, "delta": &text[..split] })),
        );
        notify(
            "item/completed",
            self.params(json!({ "item": { "type": "agentMessage", "id": id, "text": text } })),
        );
    }

    pub(super) fn command(&self, id: &str, command: &str, status: &str, output: Option<&str>) {
        let method = if status == "inProgress" {
            "item/started"
        } else {
            "item/completed"
        };
        notify(
            method,
            self.params(json!({ "item": {
                "type": "commandExecution", "id": id, "command": command, "cwd": "/work",
                "status": status, "commandActions": [], "aggregatedOutput": output,
                "exitCode": if status == "completed" { json!(0) } else { Value::Null },
            }})),
        );
    }

    pub(super) fn pass_on(&self, to: &str, client_id: &Value) {
        self.started();
        reads(&json!(self.thread), &json!(self.id), client_id);
        notify(
            "item/completed",
            self.params(json!({ "item": {
                "type": "subAgentActivity", "id": "pass", "kind": "interacted",
                "agentThreadId": to, "agentPath": format!("/root/{to}"),
            }})),
        );
        self.completed("completed", Value::Null);
    }

    pub(super) fn completion(&self, prompt: &str) {
        let reasoning = self.params(json!({ "itemId": "r-1" }));
        notify(
            "item/started",
            self.params(json!({ "item": { "type": "reasoning", "id": "r-1" } })),
        );
        let (summary, content) = if self.summarize {
            (json!(["Planning", "carefully"]), json!(["raw thoughts"]))
        } else {
            (json!([]), json!([]))
        };
        for (method, delta) in [
            ("item/reasoning/summaryTextDelta", "Planning"),
            ("item/reasoning/textDelta", "raw thoughts"),
            ("item/reasoning/summaryPartAdded", ""),
            ("item/reasoning/summaryTextDelta", "carefully"),
        ]
        .into_iter()
        .filter(|_| self.summarize)
        {
            let mut params = reasoning.clone();
            params["delta"] = json!(delta);
            notify(method, params);
        }
        notify(
            "item/completed",
            self.params(json!({ "item": {
                "type": "reasoning", "id": "r-1", "summary": summary, "content": content
            }})),
        );
        let mut late = reasoning.clone();
        late["delta"] = json!(" again");
        notify("item/reasoning/summaryTextDelta", late);
        notify(
            "turn/plan/updated",
            self.params(json!({ "plan": [
                { "step": "Inspect workspace", "status": "completed" },
                { "step": "Answer", "status": "inProgress" }
            ]})),
        );
        self.command("cmd-ls", "ls", "inProgress", None);
        notify(
            "item/commandExecution/outputDelta",
            self.params(json!({ "itemId": "cmd-ls", "delta": "Cargo.toml\n" })),
        );
        self.command("cmd-ls", "ls", "completed", Some("Cargo.toml\n"));
        notify(
            "item/agentMessage/delta",
            json!({ "threadId": "thr-other", "turnId": "turn-x", "itemId": "m", "delta": "LEAK" }),
        );
        let breakdown = |total: u64| {
            json!({ "totalTokens": total, "inputTokens": total, "cachedInputTokens": 0,
                    "outputTokens": 0, "reasoningOutputTokens": 0 })
        };
        notify(
            "thread/tokenUsage/updated",
            self.params(json!({ "tokenUsage": {
                "total": breakdown(90_000), "last": breakdown(30_000), "modelContextWindow": 258_400
            }})),
        );
        notify(
            "thread/tokenUsage/updated",
            self.params(json!({ "tokenUsage": { "total": {}, "last": { "totalTokens": -1 } } })),
        );
        let response = if prompt.starts_with("Create a concise title") {
            format!("codex title{}", self.suffix)
        } else {
            format!("codex mock: {prompt}{}", self.suffix)
        };
        self.message("msg-1", &response);
        self.completed("completed", Value::Null);
    }
}
