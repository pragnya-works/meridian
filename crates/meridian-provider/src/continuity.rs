//! Whether an agent session holds its thread's conversation. Every adapter
//! that keeps sessions uses this, so none can send a bare follow-up to a
//! session that never received what came before it.

use crate::{ProviderError, ProviderEvent};
use meridian_core::handoff::Conversation;
use meridian_core::ids::{RunId, ThreadId};
use std::sync::{Mutex, PoisonError};
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Holds {
    /// A new session, or one that has not yet answered a prompt.
    #[default]
    Nothing,
    /// Reopened by id: it may lack the end of the conversation.
    Reopened,
    /// The agent has answered in this session since it was opened.
    Everything,
}

/// What a turn's prompt must carry, and whether its answer proves the session
/// took it.
pub(crate) struct Preamble<'a> {
    pub text: Option<&'a str>,
    pub confirms: bool,
}

#[derive(Default)]
pub(crate) struct SessionMemory(Mutex<Holds>);

impl SessionMemory {
    pub fn new(holds: Holds) -> Self {
        Self(Mutex::new(holds))
    }

    /// Carries what a session held into the process that reopens it.
    pub fn reopened(&self) -> Holds {
        match *self.lock() {
            Holds::Nothing => Holds::Nothing,
            Holds::Reopened | Holds::Everything => Holds::Reopened,
        }
    }

    pub fn preamble<'a>(&self, conversation: &'a Conversation, message: &str) -> Preamble<'a> {
        let text = match *self.lock() {
            Holds::Nothing => conversation.history.as_deref(),
            Holds::Reopened => conversation.catch_up.as_deref(),
            Holds::Everything => conversation.missed.as_deref(),
        };
        // A slash command must open the prompt, so what the session lacks
        // waits for the next message.
        let deferred = text.is_some() && is_command(message);
        Preamble {
            text: text.filter(|_| !deferred),
            confirms: !deferred,
        }
    }

    /// The agent answered a prompt that carried its preamble.
    pub fn confirm(&self) {
        *self.lock() = Holds::Everything;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Holds> {
        // A single value, so there is no half-written state to distrust.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A turn's claim on its session, open until the agent shows it took the
/// prompt.
pub(crate) struct Binding {
    thread_id: ThreadId,
    run_id: RunId,
    open: bool,
}

impl Binding {
    pub fn new(thread_id: &ThreadId, run_id: &RunId, preamble: &Preamble<'_>) -> Self {
        Self {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            open: preamble.confirms,
        }
    }

    /// The first time `answered` holds, the session is known to have the
    /// conversation and is reported so a later turn can reopen it.
    pub async fn report(
        &mut self,
        answered: bool,
        memory: &SessionMemory,
        session_id: &str,
        events: &mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        if !answered || !std::mem::take(&mut self.open) {
            return Ok(());
        }
        memory.confirm();
        events
            .send(ProviderEvent::SessionBound {
                thread_id: self.thread_id.clone(),
                run_id: self.run_id.clone(),
                session_id: session_id.to_owned(),
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }
}

/// `/name` or `/name arguments`, as opposed to a message that opens with a path.
fn is_command(message: &str) -> bool {
    message
        .strip_prefix('/')
        .and_then(|rest| rest.split_whitespace().next())
        .is_some_and(|name| !name.contains('/'))
}

/// The prompt an agent receives: what its session lacks, then the message.
pub(crate) fn with_preamble(preamble: Option<&str>, message: &str) -> String {
    match preamble {
        Some(preamble) => format!("{preamble}\n\n{message}"),
        None => message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conversation() -> Conversation {
        Conversation {
            history: Some("history".into()),
            missed: Some("missed".into()),
            catch_up: Some("catch-up".into()),
            ..Conversation::default()
        }
    }

    #[test]
    fn a_session_is_told_what_it_lacks_until_it_answers() {
        let conversation = conversation();
        let memory = SessionMemory::default();
        for _ in 0..2 {
            // A prompt that failed before any answer changes nothing.
            let preamble = memory.preamble(&conversation, "continue");
            assert_eq!(preamble.text, Some("history"));
            assert!(preamble.confirms);
        }
        assert_eq!(memory.reopened(), Holds::Nothing);
        memory.confirm();
        // Turns that never reached any agent are still owed to this one.
        assert_eq!(
            memory.preamble(&conversation, "continue").text,
            Some("missed")
        );
        assert_eq!(memory.reopened(), Holds::Reopened);
        let reopened = SessionMemory::new(memory.reopened());
        assert_eq!(
            reopened.preamble(&conversation, "continue").text,
            Some("catch-up")
        );
    }

    #[test]
    fn a_slash_command_defers_the_preamble_but_a_path_does_not() {
        let conversation = conversation();
        let memory = SessionMemory::default();
        let command = memory.preamble(&conversation, "/compact now");
        assert_eq!((command.text, command.confirms), (None, false));
        let path = memory.preamble(&conversation, "/usr/local/bin is missing");
        assert_eq!((path.text, path.confirms), (Some("history"), true));
    }
}
