use crate::ProviderError;
use crate::event::ProviderEvent;
use meridian_core::handoff::Conversation;
use meridian_core::ids::{RunId, ThreadId};
use std::sync::{Mutex, PoisonError};
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Holds {
    #[default]
    Nothing,
    Reopened,
    Everything,
}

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
        let deferred = text.is_some() && is_command(message);
        Preamble {
            text: text.filter(|_| !deferred),
            confirms: !deferred,
        }
    }

    pub fn confirm(&self) {
        *self.lock() = Holds::Everything;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Holds> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) struct Binding {
    thread_id: ThreadId,
    run_id: RunId,
    open: bool,
    turn_id: Option<String>,
    before: Option<String>,
}

impl Binding {
    pub fn new(thread_id: &ThreadId, run_id: &RunId, preamble: &Preamble<'_>) -> Self {
        Self {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            open: preamble.confirms,
            turn_id: None,
            before: None,
        }
    }

    pub fn position(&mut self, turn_id: &str) {
        if let Some(previous) = self.turn_id.as_deref() {
            if previous == turn_id {
                return;
            }
            self.open = true;
        } else if !self.open {
            return;
        }
        self.turn_id = Some(turn_id.to_owned());
    }

    pub fn starts_after(&mut self, cursor: &str) {
        if self.open {
            self.before.get_or_insert_with(|| cursor.to_owned());
        }
    }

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
                turn_id: self.turn_id.clone(),
                before: self.before.clone(),
                thread_id: self.thread_id.clone(),
                run_id: self.run_id.clone(),
                session_id: session_id.to_owned(),
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }
}

fn is_command(message: &str) -> bool {
    message
        .strip_prefix('/')
        .and_then(|rest| rest.split_whitespace().next())
        .is_some_and(|name| !name.contains('/'))
}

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
            let preamble = memory.preamble(&conversation, "continue");
            assert_eq!(preamble.text, Some("history"));
            assert!(preamble.confirms);
        }
        assert_eq!(memory.reopened(), Holds::Nothing);
        memory.confirm();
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
