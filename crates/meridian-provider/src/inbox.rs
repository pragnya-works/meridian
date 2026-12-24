//! The agent's messages for one turn.

use meridian_acp::{AcpClient, AcpClientEvent, JsonRpcError};
use tokio::sync::mpsc;

/// Receives a turn's messages. An agent waits for the answer to a request, so
/// the ones the turn never got to are refused when it ends. Later ones no
/// longer get in here, which leaves them to whoever sends.
pub(crate) struct Inbox {
    messages: mpsc::UnboundedReceiver<AcpClientEvent>,
    client: AcpClient,
}

impl Inbox {
    pub fn new(messages: mpsc::UnboundedReceiver<AcpClientEvent>, client: AcpClient) -> Self {
        Self { messages, client }
    }

    pub async fn recv(&mut self) -> Option<AcpClientEvent> {
        self.messages.recv().await
    }

    pub fn try_recv(&mut self) -> Option<AcpClientEvent> {
        self.messages.try_recv().ok()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        self.messages.close();
        let unread: Vec<_> = std::iter::from_fn(|| self.try_recv())
            .filter(|event| matches!(event, AcpClientEvent::Request { .. }))
            .collect();
        if unread.is_empty() {
            return;
        }
        let client = self.client.clone();
        tokio::spawn(async move {
            for event in unread {
                refuse(&client, event).await;
            }
        });
    }
}

/// Answers a request that no turn takes, so the agent does not wait for it.
/// Other messages need no answer.
pub(crate) async fn refuse(client: &AcpClient, event: AcpClientEvent) {
    let AcpClientEvent::Request { id, method, .. } = event else {
        return;
    };
    let error = JsonRpcError {
        code: -32603,
        message: format!("no active Meridian turn to handle {method}"),
        data: None,
    };
    let _ = client.respond_error(id, error).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[tokio::test]
    async fn requests_the_turn_never_read_are_refused() {
        let (ours, agent) = tokio::io::duplex(4096);
        let (reader, writer) = tokio::io::split(ours);
        let (client, _events) = AcpClient::new(reader, writer);
        let (sender, messages) = mpsc::unbounded_channel();
        let request = |id| AcpClientEvent::Request {
            id: json!(id),
            method: "ask".to_owned(),
            params: Value::Null,
        };
        sender.send(request(1)).unwrap();
        sender.send(request(2)).unwrap();
        drop(Inbox::new(messages, client));

        let mut lines = BufReader::new(agent).lines();
        for id in [1, 2] {
            let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
                .await
                .expect("the agent got no answer")
                .unwrap()
                .unwrap();
            let answer: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(answer["id"], id);
            assert!(answer["error"]["message"].is_string(), "{answer}");
        }
        // Whoever sends learns that the turn is over.
        assert!(sender.send(request(3)).is_err());
    }
}
