mod client;
mod protocol;
mod transport;

pub use client::{AcpClient, PendingRequest};
pub use protocol::{
    AcpClientEvent, AcpError, AcpResult, ClientCapabilities, ElicitationCapabilities,
    FormCapability, FsCapabilities, JsonRpcError, NewSession, PROTOCOL_VERSION, Sequenced,
    SubagentCapabilities,
};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use transport::EventSender;
pub use transport::{AcpEvents, AcpProcess, StderrTail, spawn_agent_process, spawn_process};

type Response = (Result<Value, JsonRpcError>, u64);
type Reply = oneshot::Sender<Response>;

enum Incoming {
    Event(AcpClientEvent),
    OrderedResponse(Reply, Response),
}

impl Incoming {
    fn event(self) -> Option<AcpClientEvent> {
        match self {
            Self::Event(event) => Some(event),
            Self::OrderedResponse(reply, response) => {
                let _ = reply.send(response);
                None
            }
        }
    }
}

impl AcpEvents {
    pub async fn recv(&mut self) -> Option<AcpClientEvent> {
        loop {
            if let Some(event) = self.0.recv().await?.event() {
                return Some(event);
            }
        }
    }

    pub fn try_recv(&mut self) -> Result<AcpClientEvent, mpsc::error::TryRecvError> {
        loop {
            if let Some(event) = self.0.try_recv()?.event() {
                return Ok(event);
            }
        }
    }
}

fn send_event(events: &EventSender, event: AcpClientEvent) {
    let _ = events.send(Incoming::Event(event));
}

fn with_meta(mut params: Value, meta: Value) -> Value {
    if !meta.is_null() {
        params["_meta"] = meta;
    }
    params
}
