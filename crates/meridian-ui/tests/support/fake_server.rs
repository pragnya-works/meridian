use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

pub enum Reply {
    Send(Value),
    Oversized,
    HangUp,
}

pub struct Request {
    pub id: String,
    pub method: String,
    pub replies: mpsc::UnboundedSender<Reply>,
}

pub fn answer(id: &str, result: Value) -> Reply {
    Reply::Send(json!({"type": "response", "id": id, "result": result}))
}

pub async fn serve() -> (String, mpsc::UnboundedReceiver<Request>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (requests, received) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::spawn(connection(stream, requests.clone()));
        }
    });
    (url, received)
}

async fn connection(mut stream: TcpStream, requests: mpsc::UnboundedSender<Request>) {
    let mut start = [0; 1];
    if stream.peek(&mut start).await.unwrap() == 0 {
        return;
    }
    if start == *b"P" {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        let body = r#"{"ticket":"fake"}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        return;
    }
    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
    let (replies, mut outgoing) = mpsc::unbounded_channel();
    loop {
        tokio::select! {
            message = socket.next() => {
                let Some(Ok(Message::Text(text))) = message else { return };
                let request: Value = serde_json::from_str(&text).unwrap();
                let field = |name: &str| request[name].as_str().unwrap().to_owned();
                let request = Request {
                    id: field("id"),
                    method: field("method"),
                    replies: replies.clone(),
                };
                if requests.send(request).is_err() {
                    return;
                }
            }
            reply = outgoing.recv() => match reply {
                Some(Reply::Send(value)) => {
                    let text = value.to_string().into();
                    socket.send(Message::Text(text)).await.unwrap();
                }
                Some(Reply::Oversized) => {
                    let bytes = 128_u64 * 1024 * 1024 + 1;
                    socket.get_mut().write_all(&[0x81, 127]).await.unwrap();
                    socket.get_mut().write_all(&bytes.to_be_bytes()).await.unwrap();
                }
                Some(Reply::HangUp) | None => return,
            }
        }
    }
}
