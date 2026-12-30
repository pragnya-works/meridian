use super::protocol::ClientCommand;
use super::{Connection, Notifier};
use futures_util::SinkExt;
use meridian_core::ids::ThreadId;
use std::collections::HashSet;
use std::convert::Infallible;
use tokio::sync::mpsc as tokio_mpsc;
use tokio_tungstenite::tungstenite::{Error, Message};

const OFFLINE: &str = "Meridian is disconnected. Try again once it has reconnected.";

pub(super) async fn while_offline<F: Future>(
    commands: &mut tokio_mpsc::UnboundedReceiver<ClientCommand>,
    deferred: &mut HashSet<ThreadId>,
    notifier: &Notifier,
    work: F,
) -> Option<F::Output> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            output = &mut work => return Some(output),
            command = commands.recv() => match command {
                None | Some(ClientCommand::Shutdown) => return None,
                Some(ClientCommand::CloseTerminal(input)) => { deferred.insert(input.thread_id); }
                Some(
                    ClientCommand::Refresh
                    | ClientCommand::TerminalInput(_)
                    | ClientCommand::ResizeTerminal(_),
                ) => {}
                Some(command) => refuse(command, notifier).await,
            },
        }
    }
}

async fn refuse(command: ClientCommand, notifier: &Notifier) {
    let nowhere = futures_util::sink::drain::<Message>()
        .sink_map_err(|never: Infallible| -> Error { match never {} });
    let mut connection = Connection::new(nowhere);
    if connection.execute(command, true, notifier).await.is_err() {
        return;
    }
    let unanswered = connection.pending.keys().cloned().collect::<Vec<_>>();
    for id in unanswered {
        if connection
            .fail(id, OFFLINE.to_owned(), notifier)
            .await
            .is_err()
        {
            return;
        }
    }
}
