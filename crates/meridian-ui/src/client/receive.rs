use super::protocol::ClientUpdate;
use super::responses::Pending;
use super::{Connection, Notifier};
use futures_util::SinkExt;
use meridian_server::transport::{ServerEnvelope, WireError};
use serde::Deserialize;
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

#[derive(Deserialize)]
struct Addressed {
    id: Option<String>,
}

impl<S> Connection<S>
where
    S: SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    pub(super) async fn receive(&mut self, text: &str, notifier: &Notifier) -> Result<(), String> {
        let envelope = match serde_json::from_str::<ServerEnvelope>(text) {
            Ok(envelope) => envelope,
            Err(error) => return self.unreadable(text, &error, notifier).await,
        };
        match envelope {
            ServerEnvelope::Response { id, result, error } => {
                self.handle_response(id, result, error, notifier).await?;
            }
            ServerEnvelope::Events { events } => notifier.send(ClientUpdate::Events(events)),
            ServerEnvelope::ResyncRequired => notifier.send(ClientUpdate::ResyncRequired),
            ServerEnvelope::Terminal { event } => notifier.send(ClientUpdate::Terminal(event)),
            ServerEnvelope::TerminalSyncRequired => {
                notifier.send(ClientUpdate::TerminalSyncRequired);
            }
            ServerEnvelope::ProviderChanged {
                provider_instance_id,
            } => {
                self.call(
                    "provider.list",
                    json!({}),
                    Pending::ProvidersChanged(provider_instance_id),
                )
                .await?;
            }
        }
        Ok(())
    }

    pub(super) async fn fail(
        &mut self,
        id: String,
        message: String,
        notifier: &Notifier,
    ) -> Result<(), String> {
        let error = WireError {
            code: -32000,
            message,
        };
        self.handle_response(id, None, Some(error), notifier).await
    }

    async fn unreadable(
        &mut self,
        text: &str,
        error: &serde_json::Error,
        notifier: &Notifier,
    ) -> Result<(), String> {
        let message = format!("Meridian could not read what the server sent: {error}");
        match serde_json::from_str::<Addressed>(text) {
            Ok(Addressed { id: Some(id) }) => self.fail(id, message, notifier).await,
            _ => {
                notifier.send(ClientUpdate::Error(message));
                notifier.send(ClientUpdate::ResyncRequired);
                Ok(())
            }
        }
    }
}
