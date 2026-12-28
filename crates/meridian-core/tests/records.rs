use chrono::{DateTime, TimeDelta, Utc};
use meridian_core::domain::{
    Message, MessageRole, MessageStatus, Run, RunStatus, ThreadState, TurnItem, TurnItemKind,
    TurnItemStatus,
};
use meridian_core::ids::{EventId, MessageId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{DomainEvent, DomainEventKind, find};

const START: DateTime<Utc> = DateTime::<Utc>::UNIX_EPOCH;

struct Chat {
    id: ThreadId,
    state: ThreadState,
}

impl Chat {
    fn new() -> Self {
        Self {
            id: ThreadId::new(),
            state: ThreadState::default(),
        }
    }

    fn put(&mut self, kind: DomainEventKind) {
        self.state.apply(&DomainEvent {
            id: EventId::new(),
            thread_id: self.id.clone(),
            run_id: None,
            occurred_at: START,
            kind,
        });
    }

    fn message(&mut self, id: &str, nanos: i64, text: &str) {
        let message = Message {
            id: MessageId::parse(id).unwrap(),
            thread_id: self.id.clone(),
            run_id: None,
            role: MessageRole::User,
            text: text.into(),
            attachments: vec![],
            status: MessageStatus::Completed,
            created_at: START + TimeDelta::nanoseconds(nanos),
            updated_at: START,
        };
        self.put(DomainEventKind::MessageUpdated { message });
    }

    fn item(&mut self, id: &str, ordinal: u32, text: &str) {
        let item = TurnItem {
            id: TurnItemId::parse(id).unwrap(),
            thread_id: self.id.clone(),
            run_id: None,
            parent_item_id: None,
            ordinal,
            kind: TurnItemKind::ToolCall,
            status: TurnItemStatus::Completed,
            title: None,
            text: Some(text.into()),
            payload: None,
            created_at: START,
            updated_at: START,
        };
        self.put(DomainEventKind::TurnItemUpdated { item });
    }

    fn run(&mut self, id: &str, ordinal: u32) {
        let run = Run {
            id: RunId::parse(id).unwrap(),
            thread_id: self.id.clone(),
            ordinal,
            status: RunStatus::Queued,
            trigger_message_id: None,
            root_node_id: None,
            created_at: START,
            started_at: None,
            completed_at: None,
            error: None,
            metadata: Default::default(),
        };
        self.put(DomainEventKind::RunUpdated { run });
    }

    fn messages(&self) -> Vec<(&str, &str)> {
        let messages = self.state.messages.iter();
        messages
            .map(|message| (message.id.as_str(), message.text.as_str()))
            .collect()
    }

    fn items(&self) -> Vec<(&str, &str)> {
        let items = self.state.turn_items.iter();
        items
            .map(|item| (item.id.as_str(), item.text.as_deref().unwrap()))
            .collect()
    }
}

#[test]
fn messages_stay_in_the_order_they_are_saved_in_whatever_order_they_arrive() {
    let mut chat = Chat::new();
    chat.message("msg_c", 5_000, "c");
    chat.message("msg_a", 9_000, "the last, though its id is the first");
    chat.message("msg_e", 1_000, "the first, though its id is the last");
    chat.message("msg_d", 5_900, "same microsecond as c, so by id");
    chat.message("msg_b", 5_999, "same microsecond as c, so by id");
    let ids = chat.messages().into_iter().map(|(id, _)| id);
    let ids = ids.collect::<Vec<_>>();
    assert_eq!(ids, ["msg_e", "msg_b", "msg_c", "msg_d", "msg_a"]);
    chat.message("msg_c", 5_000, "changed");
    assert_eq!(chat.messages()[2], ("msg_c", "changed"));
    assert_eq!(chat.messages().len(), 5);
}

#[test]
fn an_item_that_gets_another_place_moves_there_once() {
    let mut chat = Chat::new();
    for (id, ordinal) in [("item_a", 1), ("item_b", 2), ("item_c", 3)] {
        chat.item(id, ordinal, "old");
    }
    chat.item("item_a", 4, "last");
    let moved = [("item_b", "old"), ("item_c", "old"), ("item_a", "last")];
    assert_eq!(chat.items(), moved);
    chat.item("item_c", 1, "first");
    let moved = [("item_c", "first"), ("item_b", "old"), ("item_a", "last")];
    assert_eq!(chat.items(), moved);
    chat.item("item_d", 2, "after its equal");
    assert_eq!(chat.items()[2], ("item_d", "after its equal"));
    chat.item("item_b", 2, "stays before its equal");
    assert_eq!(chat.items()[1], ("item_b", "stays before its equal"));
}

#[test]
fn runs_follow_their_ordinal_and_are_found_by_id() {
    let mut chat = Chat::new();
    for (id, ordinal) in [("run_b", 2), ("run_a", 1), ("run_c", 3)] {
        chat.run(id, ordinal);
    }
    let ordinals = chat.state.runs.iter().map(|run| run.ordinal);
    assert_eq!(ordinals.collect::<Vec<_>>(), [1, 2, 3]);
    let found = find(&chat.state.runs, "run_b");
    assert_eq!(found.map(|run| run.ordinal), Some(2));
    assert_eq!(find(&chat.state.runs, "run_d"), None);
}
