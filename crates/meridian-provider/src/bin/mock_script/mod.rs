//! Lets a test spell out the messages a mock agent sends. The prompt
//! `script:` followed by a JSON array plays the array: each entry is written
//! as one message, except `{"await": n}`, which waits until the client has
//! sent `n` replies or stops. The string `"$RECEIVED"` becomes those, as JSON
//! text.

use serde_json::Value;
use std::collections::VecDeque;

#[derive(Default)]
pub struct Script {
    steps: VecDeque<Value>,
    received: Vec<Value>,
}

impl Script {
    /// Reads the script in `prompt`, if it is one, with `names` filled in.
    /// It still knows what the client sent during the `earlier` one.
    pub fn parse(prompt: &str, names: &[(&str, &str)], earlier: Option<Self>) -> Option<Self> {
        let mut source = prompt.strip_prefix("script:")?.to_owned();
        for (name, value) in names {
            source = source.replace(name, value);
        }
        Some(Self {
            steps: serde_json::from_str(&source).ok()?,
            received: earlier.map(|script| script.received).unwrap_or_default(),
        })
    }

    pub fn receive(&mut self, message: Value) {
        self.received.push(message);
    }

    /// Plays the script up to where it has to wait.
    pub fn play(&mut self, write: impl Fn(Value)) {
        while let Some(step) = self.steps.pop_front() {
            if let Some(wanted) = step.get("await").and_then(Value::as_u64) {
                if (self.received.len() as u64) < wanted {
                    self.steps.push_front(step);
                    return;
                }
                continue;
            }
            let mut message = step;
            fill(
                &mut message,
                &Value::from(self.received.clone()).to_string(),
            );
            write(message);
        }
    }
}

/// Puts `received` wherever `message` asks for it.
fn fill(message: &mut Value, received: &str) {
    match message {
        Value::String(text) if text == "$RECEIVED" => received.clone_into(text),
        Value::Array(values) => values.iter_mut().for_each(|value| fill(value, received)),
        Value::Object(fields) => fields.values_mut().for_each(|value| fill(value, received)),
        _ => {}
    }
}
