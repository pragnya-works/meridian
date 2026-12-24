use super::mock_script::Script;
use serde_json::{Value, json};

pub struct OpenCode {
    busy: u64,
    close_fails: bool,
}

impl OpenCode {
    pub fn from_env() -> Option<Self> {
        std::env::var_os("MOCK_OPENCODE")?;
        let busy = std::env::var("MOCK_OPENCODE_BUSY").ok();
        Some(Self {
            busy: busy.and_then(|busy| busy.parse().ok()).unwrap_or(0),
            close_fails: std::env::var_os("MOCK_CLOSE_FAILS").is_some(),
        })
    }

    pub fn handle(
        &mut self,
        method: &str,
        id: Option<&Value>,
        params: &Value,
        script: Option<&mut Script>,
        write: fn(Value),
    ) -> bool {
        let session = &params["sessionId"];
        let result = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
        let refused = |message: &str| {
            let error = json!({"code": -32602, "message": message});
            json!({"jsonrpc": "2.0", "id": id, "error": error})
        };
        let (reply, did) = match method {
            "session/close" if self.close_fails => {
                (refused("cannot close"), Some(json!({"refused": session})))
            }
            "session/close" => (result(json!({})), Some(json!({"close": session}))),
            "session/resume" => (result(json!({})), Some(json!({"resume": session}))),
            "_session/steering" if params["prompt"][0]["type"] == "image" => {
                if self.busy == 0 {
                    (result(json!({"outcome": "promptRequired"})), None)
                } else {
                    self.busy -= 1;
                    (
                        refused("image has no data"),
                        Some(json!({"probe": session})),
                    )
                }
            }
            "_session/steering" => {
                let text = &params["prompt"][0]["text"];
                let did = json!({"steer": session, "text": text});
                (result(json!({"outcome": "injected"})), Some(did))
            }
            _ => return false,
        };
        write(reply);
        if let (Some(did), Some(script)) = (did, script) {
            script.receive(did);
            script.play(write);
        }
        true
    }
}
