use super::protocol::{
    AcpError, AcpResult, ClientCapabilities, JsonRpcError, NewSession, OutgoingMessage,
    PROTOCOL_VERSION, Sequenced,
};
use super::transport::{AcpEvents, id_key, read_loop, write_loop};
use super::{Reply, Response, with_meta};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};

pub(super) struct SharedState {
    pub(super) pending: Mutex<HashMap<String, PendingReply>>,
    next_id: AtomicU64,
    pub(super) read_seq: AtomicU64,
    pub(super) close_reason: Mutex<Option<String>>,
}

pub(super) struct PendingReply {
    pub(super) reply: Reply,
    pub(super) ordered: bool,
}

impl SharedState {
    pub(super) fn close(&self, reason: String) -> bool {
        let mut close_reason = self.close_reason.lock().expect("ACP close mutex poisoned");
        if close_reason.is_some() {
            return false;
        }
        *close_reason = Some(reason.clone());
        let mut pending = self.pending.lock().expect("ACP pending mutex poisoned");
        for (_, PendingReply { reply, .. }) in pending.drain() {
            let _ = reply.send((
                Err(JsonRpcError {
                    code: -32000,
                    message: reason.clone(),
                    data: None,
                }),
                0,
            ));
        }
        true
    }

    fn close_reason(&self) -> Option<String> {
        self.close_reason
            .lock()
            .expect("ACP close mutex poisoned")
            .clone()
    }
}

#[derive(Clone)]
pub struct AcpClient {
    pub(super) outgoing: mpsc::Sender<OutgoingMessage>,
    pub(super) shared: Arc<SharedState>,
}

pub struct PendingRequest {
    pub(super) shared: Arc<SharedState>,
    pub(super) key: String,
    pub(super) reply: oneshot::Receiver<Response>,
    pub(super) sent_after: u64,
}

impl PendingRequest {
    pub async fn response(self) -> AcpResult<Value> {
        Ok(self.sequenced_response().await?.value)
    }

    pub async fn sequenced_response(mut self) -> AcpResult<Sequenced> {
        match (&mut self.reply).await {
            Ok((Ok(value), seq)) => Ok(Sequenced {
                value,
                seq,
                sent_after: self.sent_after,
            }),
            Ok((Err(error), _)) => Err(AcpError::JsonRpc(error.code, error.into_description())),
            Err(_) => Err(AcpError::TransportClosed(
                "response channel closed".to_owned(),
            )),
        }
    }
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        self.shared
            .pending
            .lock()
            .expect("ACP pending mutex poisoned")
            .remove(&self.key);
    }
}

impl AcpClient {
    pub fn new<R, W>(reader: R, writer: W) -> (Self, AcpEvents)
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let (outgoing, outgoing_rx) = mpsc::channel(256);
        let (events, events_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(SharedState {
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            read_seq: AtomicU64::new(0),
            close_reason: Mutex::new(None),
        });
        tokio::spawn(write_loop(
            writer,
            outgoing_rx,
            shared.clone(),
            events.clone(),
        ));
        tokio::spawn(read_loop(reader, shared.clone(), events));
        (Self { outgoing, shared }, AcpEvents(events_rx))
    }

    pub fn close_reason(&self) -> Option<String> {
        self.shared.close_reason()
    }

    pub async fn request(&self, method: impl Into<String>, params: Value) -> AcpResult<Value> {
        self.start_request(method, params).await?.response().await
    }

    pub async fn sequenced_request(
        &self,
        method: impl Into<String>,
        params: Value,
    ) -> AcpResult<Sequenced> {
        self.start_request(method, params)
            .await?
            .sequenced_response()
            .await
    }

    pub async fn start_request(
        &self,
        method: impl Into<String>,
        params: Value,
    ) -> AcpResult<PendingRequest> {
        self.enqueue_request(method.into(), params, false).await
    }

    async fn enqueue_request(
        &self,
        method: String,
        params: Value,
        ordered: bool,
    ) -> AcpResult<PendingRequest> {
        if let Some(reason) = self.shared.close_reason() {
            return Err(AcpError::TransportClosed(reason));
        }
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let key = id_key(&Value::from(id));
        let (reply, rx) = oneshot::channel();
        self.shared
            .pending
            .lock()
            .expect("ACP pending mutex poisoned")
            .insert(key.clone(), PendingReply { reply, ordered });
        let pending = PendingRequest {
            shared: self.shared.clone(),
            key,
            reply: rx,
            sent_after: self.shared.read_seq.load(Ordering::SeqCst),
        };
        if self
            .outgoing
            .send(OutgoingMessage::Request { id, method, params })
            .await
            .is_err()
        {
            return Err(AcpError::TransportClosed("writer stopped".to_owned()));
        }
        Ok(pending)
    }

    pub async fn notify(&self, method: impl Into<String>, params: Value) -> AcpResult<()> {
        self.outgoing
            .send(OutgoingMessage::Notification {
                method: method.into(),
                params,
            })
            .await
            .map_err(|_| AcpError::TransportClosed("writer stopped".to_owned()))
    }

    pub async fn respond(&self, id: Value, result: Value) -> AcpResult<()> {
        self.outgoing
            .send(OutgoingMessage::Response {
                id,
                result: Ok(result),
                flushed: None,
            })
            .await
            .map_err(|_| AcpError::TransportClosed("writer stopped".to_owned()))
    }

    pub async fn respond_flushed(&self, id: Value, result: Value) -> AcpResult<()> {
        let (flushed, wait) = oneshot::channel();
        self.outgoing
            .send(OutgoingMessage::Response {
                id,
                result: Ok(result),
                flushed: Some(flushed),
            })
            .await
            .map_err(|_| AcpError::TransportClosed("writer stopped".to_owned()))?;
        wait.await
            .map_err(|_| AcpError::TransportClosed("response was not flushed".to_owned()))
    }

    pub async fn respond_error(&self, id: Value, error: JsonRpcError) -> AcpResult<()> {
        self.outgoing
            .send(OutgoingMessage::Response {
                id,
                result: Err(error),
                flushed: None,
            })
            .await
            .map_err(|_| AcpError::TransportClosed("writer stopped".to_owned()))
    }

    pub async fn initialize(
        &self,
        client_name: &str,
        client_version: &str,
        capabilities: &ClientCapabilities,
    ) -> AcpResult<Value> {
        let result = self
            .request(
                "initialize",
                serde_json::json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "clientCapabilities": capabilities,
                    "clientInfo": { "name": client_name, "version": client_version }
                }),
            )
            .await?;
        match result.get("protocolVersion").and_then(Value::as_u64) {
            Some(PROTOCOL_VERSION) => Ok(result),
            Some(other) => Err(AcpError::JsonRpc(
                -32603,
                format!("agent selected unsupported ACP protocol version {other}"),
            )),
            None => Err(AcpError::JsonRpc(
                -32603,
                "initialize response missing protocolVersion".to_owned(),
            )),
        }
    }

    pub async fn authenticate(&self, method_id: &str) -> AcpResult<Value> {
        self.request("authenticate", serde_json::json!({ "methodId": method_id }))
            .await
    }

    pub async fn session_new(
        &self,
        cwd: impl Into<String>,
        mcp_servers: Value,
        meta: Value,
    ) -> AcpResult<NewSession> {
        let params = serde_json::json!({ "cwd": cwd.into(), "mcpServers": mcp_servers });
        self.opened_session("session/new", with_meta(params, meta))
            .await
    }

    pub async fn session_fork(
        &self,
        session_id: &str,
        cursor_id: &str,
        cwd: impl Into<String>,
        mcp_servers: Value,
        meta: Value,
    ) -> AcpResult<NewSession> {
        let params = serde_json::json!({
            "sessionId": session_id,
            "cursorId": cursor_id,
            "cwd": cwd.into(),
            "mcpServers": mcp_servers
        });
        self.opened_session("session/fork", with_meta(params, meta))
            .await
    }

    async fn opened_session(&self, method: &str, params: Value) -> AcpResult<NewSession> {
        let Sequenced {
            value: result, seq, ..
        } = self.sequenced_request(method, params).await?;
        let session_id = result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                AcpError::JsonRpc(-32603, format!("{method} response missing sessionId"))
            })?;
        Ok(NewSession {
            session_id,
            result,
            seq,
        })
    }

    pub async fn session_load(
        &self,
        session_id: &str,
        cwd: impl Into<String>,
        mcp_servers: Value,
        meta: Value,
    ) -> AcpResult<Sequenced> {
        let params = serde_json::json!({
            "sessionId": session_id,
            "cwd": cwd.into(),
            "mcpServers": mcp_servers
        });
        self.enqueue_request("session/load".into(), with_meta(params, meta), true)
            .await?
            .sequenced_response()
            .await
    }

    pub async fn prompt(&self, session_id: &str, prompt: Value) -> AcpResult<Value> {
        self.start_prompt(session_id, prompt)
            .await?
            .response()
            .await
    }

    pub async fn start_prompt(&self, session_id: &str, prompt: Value) -> AcpResult<PendingRequest> {
        self.enqueue_prompt(session_id, prompt, false).await
    }

    pub async fn start_ordered_prompt(
        &self,
        session_id: &str,
        prompt: Value,
    ) -> AcpResult<PendingRequest> {
        self.enqueue_prompt(session_id, prompt, true).await
    }

    async fn enqueue_prompt(
        &self,
        session_id: &str,
        prompt: Value,
        ordered: bool,
    ) -> AcpResult<PendingRequest> {
        self.enqueue_request(
            "session/prompt".into(),
            serde_json::json!({ "sessionId": session_id, "prompt": prompt }),
            ordered,
        )
        .await
    }

    pub async fn prompt_text(&self, session_id: &str, text: &str) -> AcpResult<Value> {
        self.prompt(
            session_id,
            serde_json::json!([{ "type": "text", "text": text }]),
        )
        .await
    }

    pub async fn set_mode(&self, session_id: &str, mode_id: &str) -> AcpResult<Sequenced> {
        self.sequenced_request(
            "session/set_mode",
            serde_json::json!({ "sessionId": session_id, "modeId": mode_id }),
        )
        .await
    }

    pub async fn set_model(&self, session_id: &str, model_id: &str) -> AcpResult<Sequenced> {
        self.sequenced_request(
            "session/set_model",
            serde_json::json!({ "sessionId": session_id, "modelId": model_id }),
        )
        .await
    }

    pub async fn set_config_option(
        &self,
        session_id: &str,
        config_id: &str,
        value: Value,
    ) -> AcpResult<Sequenced> {
        self.sequenced_request(
            "session/set_config_option",
            serde_json::json!({ "sessionId": session_id, "configId": config_id, "value": value }),
        )
        .await
    }

    pub async fn cancel(&self, session_id: &str) -> AcpResult<()> {
        self.notify(
            "session/cancel",
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
    }
}
