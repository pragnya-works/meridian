use futures_util::{SinkExt, StreamExt};
use meridian_server::Runtime;
use meridian_server::transport::{ServerEnvelope, TransportConfig, TransportHandle, serve};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use uuid::Uuid;

type Reply = (Option<Value>, Option<meridian_server::transport::WireError>);

pub(super) struct Settings {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    transport: TransportHandle,
}

impl Settings {
    pub(super) async fn connect(runtime: Runtime) -> Self {
        let token = Uuid::new_v4().to_string();
        let transport = serve(
            runtime,
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some(token.clone()),
            },
        )
        .await
        .unwrap();
        let address = transport.local_addr();
        let ticket: Value = reqwest::Client::new()
            .post(format!("http://{address}/auth/tickets"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let (socket, _) = connect_async(format!(
            "ws://{address}/ws?ticket={}",
            ticket["ticket"].as_str().unwrap()
        ))
        .await
        .unwrap();
        Self { socket, transport }
    }

    async fn call(&mut self, method: &str, params: Value) -> Reply {
        let request = json!({"id": "settings", "method": method, "params": params});
        self.socket
            .send(Message::Text(request.to_string().into()))
            .await
            .unwrap();
        loop {
            let message = self.socket.next().await.unwrap().unwrap();
            if let Message::Text(text) = message
                && let ServerEnvelope::Response { result, error, .. } =
                    serde_json::from_str(&text).unwrap()
            {
                return (result, error);
            }
        }
    }

    pub(super) async fn list(&mut self) -> Reply {
        self.call("provider.listCustomModels", json!({})).await
    }

    pub(super) async fn update(&mut self, params: Value) -> Reply {
        self.call("provider.updateCustomModel", params).await
    }

    pub(super) async fn close(mut self) {
        self.socket.close(None).await.unwrap();
        self.transport.shutdown().await.unwrap();
    }
}
