use super::Connection;
use super::responses::Pending;
use meridian_server::transport::MAX_REQUEST_BYTES;
use serde_json::json;
use tokio_tungstenite::tungstenite::{Error, Message};

#[tokio::test]
async fn a_request_is_sent_up_to_the_server_limit_and_held_back_one_byte_past_it() {
    let envelope = json!({"id": "ui-1", "method": "m", "params": ""})
        .to_string()
        .len();
    let fits = MAX_REQUEST_BYTES - envelope;
    for (text, sent) in [(fits, vec![MAX_REQUEST_BYTES]), (fits + 1, vec![])] {
        let mut lengths = Vec::new();
        let sink = futures_util::sink::unfold(
            &mut lengths,
            |lengths: &mut Vec<usize>, message: Message| async move {
                lengths.push(message.len());
                Ok::<_, Error>(lengths)
            },
        );
        let mut connection = Connection::new(Box::pin(sink));
        connection
            .call("m", json!("x".repeat(text)), Pending::Threads)
            .await
            .unwrap();
        assert_eq!(connection.oversized.len(), 1 - sent.len());
        drop(connection);
        assert_eq!(lengths, sent);
    }
}
