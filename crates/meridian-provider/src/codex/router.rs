//! Delivers app-server traffic to the turn it belongs to.
//!
//! One app-server speaks for every Codex thread. A turn receives its own
//! thread's messages and those of every sub-agent thread below it. Codex does
//! not announce sub-agent threads on their own; the items of the thread that
//! launched them name them.

use meridian_acp::{AcpClient, AcpClientEvent, AcpEvents, JsonRpcError};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::mpsc;

#[derive(Default)]
struct Table {
    /// Who takes a thread's messages at the moment.
    inboxes: HashMap<String, mpsc::UnboundedSender<AcpClientEvent>>,
    /// The conversation each thread belongs to; a conversation's own thread
    /// belongs to itself. It outlives a turn because a sub-agent can.
    owners: HashMap<String, String>,
}

impl Table {
    /// Records that `parent` runs `child`, if `parent` is part of a
    /// conversation. A thread never changes owners: sub-agents also name the
    /// thread that launched them.
    fn adopt(&mut self, parent: &str, child: &str) {
        if self.inboxes.contains_key(child) || self.owners.contains_key(child) {
            return;
        }
        if let Some(owner) = self.owners.get(parent).cloned() {
            self.owners.insert(child.to_owned(), owner);
        }
    }

    fn learn(&mut self, method: &str, params: &Value) {
        let Some(thread) = codex_thread_id(params) else {
            return;
        };
        if method == "thread/started" {
            let parent = params
                .pointer("/thread/source/subAgent/thread_spawn/parent_thread_id")
                .or_else(|| params.pointer("/thread/parentThreadId"))
                .and_then(Value::as_str);
            if let Some(parent) = parent {
                self.adopt(parent, thread);
            }
        }
        for child in named_threads(&params["item"]) {
            self.adopt(thread, child);
        }
    }

    fn inbox(&self, params: &Value) -> Option<&mpsc::UnboundedSender<AcpClientEvent>> {
        let thread = codex_thread_id(params)?;
        let owner = self.owners.get(thread).map_or(thread, String::as_str);
        self.inboxes.get(owner)
    }
}

#[derive(Clone, Default)]
pub(super) struct Router(Arc<Mutex<Table>>);

impl Router {
    fn table(&self) -> MutexGuard<'_, Table> {
        self.0.lock().expect("codex routes mutex poisoned")
    }

    /// Takes the messages of a conversation: `thread` and its sub-agents.
    pub(super) fn open_conversation(
        &self,
        thread: &str,
    ) -> mpsc::UnboundedReceiver<AcpClientEvent> {
        self.table()
            .owners
            .insert(thread.to_owned(), thread.to_owned());
        self.open(thread)
    }

    /// Takes the messages of `thread` alone.
    pub(super) fn open(&self, thread: &str) -> mpsc::UnboundedReceiver<AcpClientEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.table().inboxes.insert(thread.to_owned(), tx);
        rx
    }

    pub(super) fn close(&self, thread: &str) {
        self.table().inboxes.remove(thread);
    }

    /// Drops a conversation that is over, with its sub-agents.
    pub(super) fn forget(&self, thread: &str) {
        let mut table = self.table();
        table.inboxes.remove(thread);
        table.owners.retain(|_, owner| owner != thread);
    }

    /// Hands an event to its turn, or returns it if no turn takes it.
    fn deliver(&self, event: AcpClientEvent) -> Option<AcpClientEvent> {
        let mut table = self.table();
        let inbox = match &event {
            AcpClientEvent::Closed { .. } => {
                for inbox in table.inboxes.values() {
                    let _ = inbox.send(event.clone());
                }
                return None;
            }
            AcpClientEvent::Malformed { error } => {
                tracing::debug!(%error, "ignored malformed codex message");
                return None;
            }
            AcpClientEvent::Request { params, .. } => table.inbox(params),
            AcpClientEvent::Notification { method, params, .. } => {
                table.learn(method, params);
                table.inbox(params)
            }
        };
        match inbox {
            Some(inbox) => inbox.send(event).err().map(|error| error.0),
            None => Some(event),
        }
    }
}

/// Routes traffic for the life of the app-server and refuses requests nobody
/// is waiting on, so Codex never blocks on them.
pub(super) fn spawn_pump(client: AcpClient, mut events: AcpEvents, router: Router) {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let Some(AcpClientEvent::Request { id, method, .. }) = router.deliver(event) {
                let _ = client
                    .respond_error(
                        id,
                        JsonRpcError {
                            code: -32603,
                            message: format!("no active Meridian turn to handle {method}"),
                            data: None,
                        },
                    )
                    .await;
            }
        }
    });
}

pub(super) fn codex_thread_id(params: &Value) -> Option<&str> {
    params
        .get("threadId")
        .or_else(|| params.pointer("/thread/id"))
        .and_then(Value::as_str)
}

/// The other threads an item is about.
fn named_threads(item: &Value) -> impl Iterator<Item = &str> {
    let receivers = item
        .get("receiverThreadIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    receivers
        .chain(item.get("agentThreadId"))
        .filter_map(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    fn notify(method: &str, params: Value) -> AcpClientEvent {
        AcpClientEvent::Notification {
            method: method.to_owned(),
            params,
            received_at: Instant::now(),
            seq: 0,
        }
    }

    fn names(thread: &str, other: &str) -> AcpClientEvent {
        notify(
            "item/completed",
            json!({"threadId": thread, "item": {"agentThreadId": other}}),
        )
    }

    fn work(thread: &str) -> AcpClientEvent {
        notify("item/started", json!({"threadId": thread, "item": {}}))
    }

    #[test]
    fn a_conversation_takes_the_messages_of_every_thread_below_it() {
        let router = Router::default();
        let mut inbox = router.open_conversation("root");
        assert!(router.deliver(work("child")).is_some(), "not named yet");
        let spawned = json!({"threadId": "root", "item": {"receiverThreadIds": ["child"]}});
        assert!(router.deliver(notify("item/completed", spawned)).is_none());
        assert!(router.deliver(names("child", "grandchild")).is_none());
        // A sub-agent that messages its parent does not become its owner.
        assert!(router.deliver(names("grandchild", "root")).is_none());
        for thread in ["root", "child", "grandchild"] {
            assert!(router.deliver(work(thread)).is_none());
        }
        assert_eq!(std::iter::from_fn(|| inbox.try_recv().ok()).count(), 6);
    }

    #[test]
    fn sub_agents_stay_with_their_conversation_between_turns() {
        let router = Router::default();
        let mut other = router.open_conversation("other");
        drop(router.open_conversation("root"));
        router.close("root");
        // A thread left running can launch another while no turn listens.
        assert!(router.deliver(names("root", "child")).is_some());
        assert!(router.deliver(names("child", "grandchild")).is_some());
        // Another conversation cannot take over a thread that has an owner.
        assert!(router.deliver(names("other", "child")).is_none());
        other.try_recv().unwrap();

        let mut inbox = router.open_conversation("root");
        assert!(router.deliver(work("grandchild")).is_none());
        inbox.try_recv().unwrap();
        assert!(other.try_recv().is_err());

        router.forget("root");
        assert!(router.deliver(work("child")).is_some());
        assert!(router.deliver(work("other")).is_none());
    }

    #[test]
    fn a_thread_announced_with_its_parent_joins_the_conversation() {
        for thread in [
            json!({"id": "child", "source": {"subAgent": {"thread_spawn": {"parent_thread_id": "root"}}}}),
            json!({"id": "child", "source": "vscode", "parentThreadId": "root"}),
        ] {
            let router = Router::default();
            let _inbox = router.open_conversation("root");
            let started = notify("thread/started", json!({ "thread": thread }));
            assert!(router.deliver(started).is_none());
            assert!(router.deliver(work("child")).is_none());
        }
        let router = Router::default();
        let _inbox = router.open_conversation("root");
        let unrelated =
            json!({"thread": {"id": "new", "source": "vscode", "parentThreadId": null}});
        assert!(
            router
                .deliver(notify("thread/started", unrelated))
                .is_some()
        );
        assert!(router.deliver(work("new")).is_some());
    }

    #[test]
    fn a_hidden_prompt_never_hears_from_other_threads() {
        let router = Router::default();
        let mut inbox = router.open("prompt");
        assert!(router.deliver(names("prompt", "child")).is_none());
        inbox.try_recv().unwrap();
        assert!(router.deliver(work("child")).is_some());
        assert!(inbox.try_recv().is_err());
    }
}
