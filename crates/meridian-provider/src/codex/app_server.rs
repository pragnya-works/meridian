use super::CodexProvider;
use super::router::{Router, spawn_pump};
use crate::ProviderError;
use crate::driver::SteerDelivery;
use meridian_acp::{AcpClient, AcpError, StderrTail, spawn_process};
use serde_json::{Value, json};
use std::fmt::Display;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Child;
use tokio::sync::Mutex;

pub(super) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct AppServer {
    pub(super) client: AcpClient,
    pub(super) child: Mutex<Child>,
    stderr: StderrTail,
    pub(super) router: Router,
    pub(super) name: String,
}

impl AppServer {
    pub(super) fn closed(&self) -> bool {
        self.client.close_reason().is_some()
    }

    pub(super) fn interrupt(&self, thread_id: String, turn_id: String) {
        let client = self.client.clone();
        tokio::spawn(async move {
            let params = json!({ "threadId": thread_id, "turnId": turn_id });
            if let Err(error) = client.request("turn/interrupt", params).await {
                tracing::warn!(%error, "codex turn/interrupt failed");
            }
        });
    }

    pub(super) async fn steer(
        &self,
        (thread_id, turn_id): (&str, &str),
        message_id: &str,
        input: Vec<Value>,
    ) -> Result<SteerDelivery, ProviderError> {
        let params = json!({
            "threadId": thread_id,
            "expectedTurnId": turn_id,
            "clientUserMessageId": message_id,
            "input": input,
        });
        let reply = self.client.request("turn/steer", params);
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, reply).await {
            Ok(Ok(result)) if result.get("turnId").and_then(Value::as_str) == Some(turn_id) => {
                Ok(SteerDelivery::Accepted)
            }
            Ok(Err(AcpError::JsonRpc(code, message)))
                if matches!(code, -32601 | -32602)
                    || message == "no active turn to steer"
                    || message.starts_with("expected active turn id ")
                    || message.contains("does not accept steering") =>
            {
                Ok(SteerDelivery::Unavailable)
            }
            Ok(Err(AcpError::JsonRpc(-32600, message))) => Err(ProviderError::Runtime(format!(
                "Codex refused the message: {message}"
            ))),
            _ => Err(unconfirmed()),
        }
    }

    pub(super) fn failure(&self, context: &str, error: impl Display) -> ProviderError {
        let stderr = self.stderr.snapshot();
        let detail = if stderr.is_empty() {
            String::new()
        } else {
            let lines = stderr.lines().collect::<Vec<_>>();
            format!(
                "\ncodex stderr:\n{}",
                lines[lines.len().saturating_sub(20)..].join("\n")
            )
        };
        ProviderError::Runtime(format!("{}: {context}: {error}{detail}", self.name))
    }
}

pub(super) fn unconfirmed() -> ProviderError {
    ProviderError::Unconfirmed("Codex did not confirm whether it received the message.".into())
}

impl CodexProvider {
    pub(super) async fn server(&self) -> Result<Arc<AppServer>, ProviderError> {
        let mut slot = self.server.lock().await;
        if let Some(server) = slot.as_ref()
            && !server.closed()
        {
            return Ok(server.clone());
        }
        let process = spawn_process(
            &self.config.program,
            &self.config.args,
            None,
            &self.config.env,
        )
        .map_err(|error| {
            ProviderError::Runtime(format!(
                "{}: failed to start `{}`: {error}",
                self.config.instance_id, self.config.program
            ))
        })?;
        let router = Router::default();
        spawn_pump(process.client.clone(), process.events, router.clone());
        let server = Arc::new(AppServer {
            client: process.client,
            child: Mutex::new(process.child),
            stderr: process.stderr,
            router,
            name: self.config.instance_id.clone(),
        });
        let initialize = server.client.request(
            "initialize",
            json!({
                "clientInfo": {
                    "name": "meridian",
                    "title": "Meridian",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": { "experimentalApi": true },
            }),
        );
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, initialize).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => return Err(server.failure("initialize failed", error)),
            Err(_) => return Err(server.failure("initialize failed", "timed out")),
        }
        server
            .client
            .notify("initialized", json!({}))
            .await
            .map_err(|error| server.failure("initialized failed", error))?;
        *slot = Some(server.clone());
        Ok(server)
    }
}
