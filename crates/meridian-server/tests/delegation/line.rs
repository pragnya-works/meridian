use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::{Duration, timeout};

pub struct Access {
    pub address: String,
    pub token: String,
}

impl Access {
    pub fn read(servers: &str) -> Self {
        let servers: Value = serde_json::from_str(servers).unwrap();
        let variable = |name: &str| {
            let env = servers[0]["env"].as_array().unwrap();
            let pair = env.iter().find(|pair| pair["name"] == name).unwrap();
            pair["value"].as_str().unwrap().to_owned()
        };
        Self {
            address: variable(meridian_server::ADDRESS_VAR),
            token: variable(meridian_server::TOKEN_VAR),
        }
    }

    pub async fn works(&self) -> bool {
        let mut line = Line::connect(&self.address, &self.token).await;
        line.send(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
            .await;
        let answer = line.next().await;
        let pong = json!({"jsonrpc": "2.0", "id": 1, "result": {}});
        assert!(answer.as_ref().is_none_or(|answer| *answer == pong));
        answer.is_some()
    }
}

pub struct Line(BufReader<TcpStream>);

impl Line {
    pub async fn connect(address: &str, token: &str) -> Self {
        let mut line = Self(BufReader::new(TcpStream::connect(address).await.unwrap()));
        line.send(token).await;
        line
    }

    pub async fn send(&mut self, text: &str) {
        let text = format!("{text}\n");
        let _ = self.0.get_mut().write_all(text.as_bytes()).await;
    }

    pub async fn next(&mut self) -> Option<Value> {
        let mut text = String::new();
        let read = timeout(Duration::from_secs(20), self.0.read_line(&mut text));
        match read.await.expect("no answer and no hang up") {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(serde_json::from_str(&text).unwrap()),
        }
    }

    pub async fn call(&mut self, name: &str, arguments: Value) -> (bool, String) {
        let request = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
                             "params": {"name": name, "arguments": arguments}});
        self.send(&request.to_string()).await;
        let response = self.next().await.unwrap();
        let result = &response["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        (result["isError"] == true, text.to_owned())
    }
}
