use super::protocol::ClientUpdate;
use super::responses::Pending;
use super::{Connection, Notifier};
use meridian_core::ids::ProjectId;
use meridian_server::transport::MAX_REQUEST_BYTES;
use serde_json::json;
use std::sync::Arc;
use tokio_tungstenite::tungstenite::{Error, Message};

#[tokio::test]
async fn a_request_is_sent_up_to_the_server_limit_and_held_back_one_byte_past_it() {
    let envelope = json!({"id": "ui-1", "method": "m", "params": ""})
        .to_string()
        .len();
    let fits = MAX_REQUEST_BYTES - envelope;
    let next = json!({"id": "ui-2", "method": "m", "params": ""})
        .to_string()
        .len();
    for (text, sent) in [
        (fits - 1, vec![MAX_REQUEST_BYTES - 1, next]),
        (fits, vec![MAX_REQUEST_BYTES, next]),
        (fits + 1, vec![next]),
    ] {
        let mut lengths = Vec::new();
        let sink =
            futures_util::sink::unfold(&mut lengths, |lengths, message: Message| async move {
                lengths.push(message.len());
                Ok::<_, Error>(lengths)
            });
        let mut connection = Connection::new(Box::pin(sink));
        for params in [json!("x".repeat(text)), json!("")] {
            connection
                .call("m", params, Pending::Threads)
                .await
                .unwrap();
        }
        assert_eq!(connection.oversized.len(), 2 - sent.len());
        drop(connection);
        assert_eq!(lengths, sent);
    }
}

#[tokio::test]
async fn an_unreadable_answer_ends_what_was_waiting_for_it() {
    let (updates, received) = std::sync::mpsc::sync_channel(8);
    let notifier = Notifier {
        updates,
        waker: Arc::new(|| {}),
    };
    let sink = futures_util::sink::unfold((), |(), _: Message| async { Ok::<_, Error>(()) });
    let mut connection = Connection::new(Box::pin(sink));
    let project_id = ProjectId::new();
    let waiting = [
        ("created", Pending::Projects(Some(project_id.clone()))),
        ("changed", Pending::ProvidersChanged("kiro".into())),
    ];
    for (id, pending) in waiting {
        connection.pending.insert(id.into(), pending);
        connection
            .handle_response(id.into(), Some(json!("nonsense")), None, &notifier)
            .await
            .unwrap();
    }

    let updates = received.try_iter().collect::<Vec<_>>();
    assert!(
        matches!(
            updates.as_slice(),
            [
                ClientUpdate::ProjectCreationFailed { project_id: id, .. },
                ClientUpdate::Error(error),
            ] if *id == project_id && error.starts_with("provider.list: ")
        ),
        "{} updates",
        updates.len()
    );
}
