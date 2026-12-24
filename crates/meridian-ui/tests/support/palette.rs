//! Driving the command palette in a window.

use crate::support::{now, shell_with_thread, thread};
use egui::accesskit::Role;
use egui::epaint::Shape;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::MessageRole;
use meridian_core::domain::Thread;
use meridian_core::domain::ThreadState;
use meridian_core::domain::TurnItem;
use meridian_core::domain::TurnItemKind;
use meridian_core::domain::TurnItemStatus;
use meridian_core::ids::EventId;
use meridian_core::ids::MessageId;
use meridian_core::ids::ThreadId;
use meridian_core::ids::TurnItemId;
use meridian_core::orchestration::DomainEvent;
use meridian_core::orchestration::DomainEventKind;
use meridian_store::MessageMatch;
use meridian_store::MessageMatches;
use meridian_store::StoredEvent;
use meridian_ui::client::ClientCommand;
use meridian_ui::client::ClientUpdate;
use meridian_ui::shell::Shell;
use meridian_ui::theme::Motion;
use serde_json::json;

/// A window with the selected thread "Open thread" and threads of the titles
/// in `others`, the first the most recently used.
pub fn window(others: &[&str]) -> (Harness<'static, Shell>, Vec<Thread>) {
    let (shell, project, open) = shell_with_thread("Open thread");
    let mut shell = shell.with_motion(Motion::Reduced);
    let mut threads = vec![open];
    for (index, title) in others.iter().enumerate() {
        let mut other = thread(&project.id, title, "replay");
        other.updated_at = now() - chrono::TimeDelta::minutes(index as i64 + 1);
        threads.push(other);
    }
    shell.apply(ClientUpdate::Threads(threads.clone()));
    let mut harness = harness_of(shell, egui::vec2(1280.0, 820.0));
    harness.state_mut().take_commands();
    (harness, threads)
}

pub fn harness_of(shell: Shell, size: egui::Vec2) -> Harness<'static, Shell> {
    let mut harness = Harness::builder()
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(120)
        .with_size(size)
        .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), shell);
    harness.run();
    harness
}

pub fn press(harness: &mut Harness<'_, Shell>, key: Key) {
    harness.key_press(key);
    harness.run();
}

pub fn command(harness: &mut Harness<'_, Shell>, key: Key) {
    harness.key_press_modifiers(Modifiers::COMMAND, key);
    harness.run();
}

pub fn open(harness: &mut Harness<'_, Shell>) {
    command(harness, Key::K);
    assert!(is_open(harness), "the palette did not open");
}

/// Types into whatever has the keyboard.
pub fn type_text(harness: &mut Harness<'_, Shell>, text: &str) {
    harness.event(egui::Event::Text(text.to_owned()));
    harness.run();
}

/// How many rows carry `label`. The sidebar has rows of its own.
pub fn rows(harness: &Harness<'_, Shell>, label: &str) -> usize {
    harness
        .query_all_by_role_and_label(Role::Button, label)
        .count()
}

/// The palette is open while its "Toggle sidebar" action is on screen.
pub fn is_open(harness: &Harness<'_, Shell>) -> bool {
    rows(harness, "Toggle sidebar, ") + rows(harness, "Toggle sidebar") > 0
        || painted(harness, "Actions")
        || painted(harness, "No matches")
        || painted(harness, "Searching messages…")
        || painted(harness, "Threads")
}

/// Whether `text` is painted where it can be seen.
pub fn painted(harness: &Harness<'_, Shell>, text: &str) -> bool {
    harness.output().shapes.iter().any(|clipped| {
        let Shape::Text(shape) = &clipped.shape else {
            return false;
        };
        shape.galley.job.text.contains(text)
            && clipped
                .clip_rect
                .intersect(harness.ctx.content_rect())
                .contains_rect(shape.visual_bounding_rect().shrink(1.0))
    })
}

pub fn settings_are_open(harness: &Harness<'_, Shell>) -> bool {
    rows(harness, "Dark") > 0
}

pub fn selected(harness: &Harness<'_, Shell>) -> Option<ThreadId> {
    harness.state().model.selected_thread.clone()
}

pub fn searches(harness: &mut Harness<'_, Shell>) -> Vec<String> {
    harness
        .state_mut()
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::SearchMessages { query } => Some(query),
            _ => None,
        })
        .collect()
}

pub fn deleted(thread: &Thread) -> ClientUpdate {
    ClientUpdate::Events(vec![StoredEvent {
        sequence: 9,
        event: DomainEvent {
            id: EventId::new(),
            thread_id: thread.id.clone(),
            run_id: None,
            occurred_at: now(),
            kind: DomainEventKind::ThreadDeleted,
        },
    }])
}

pub fn hit(thread: &Thread, excerpt: &str) -> MessageMatch {
    MessageMatch {
        thread_id: thread.id.clone(),
        message_id: MessageId::new(),
        role: MessageRole::User,
        excerpt: excerpt.to_owned(),
    }
}

pub fn answer(harness: &mut Harness<'_, Shell>, query: &str, matches: Vec<MessageMatch>) {
    harness.state_mut().apply(ClientUpdate::MessagesFound {
        query: query.to_owned(),
        result: Ok(MessageMatches {
            matches,
            more: false,
        }),
    });
    harness.run();
}

/// A transcript of `count` messages, the user's and the agent's in turn.
pub fn transcript(thread: &Thread, count: u32) -> (ThreadState, Vec<MessageId>) {
    let mut state = ThreadState {
        thread: Some(thread.clone()),
        ..ThreadState::default()
    };
    let mut messages = Vec::new();
    for index in 0..count {
        let message_id = MessageId::new();
        state.turn_items.push(TurnItem {
            id: TurnItemId::new(),
            thread_id: thread.id.clone(),
            run_id: None,
            parent_item_id: None,
            ordinal: index + 1,
            kind: if index % 2 == 0 {
                TurnItemKind::UserMessage
            } else {
                TurnItemKind::AssistantMessage
            },
            status: TurnItemStatus::Completed,
            title: None,
            text: Some(format!("remark {index:03}")),
            payload: Some(json!({ "message_id": message_id })),
            created_at: now(),
            updated_at: now(),
        });
        messages.push(message_id);
    }
    (state, messages)
}

pub fn load(harness: &mut Harness<'_, Shell>, state: ThreadState) {
    let (thread_id, load_id) = harness
        .state_mut()
        .take_commands()
        .into_iter()
        .find_map(|command| match command {
            ClientCommand::LoadThread { thread_id, load_id } => Some((thread_id, load_id)),
            _ => None,
        })
        .expect("no thread was asked for");
    harness.state_mut().apply(ClientUpdate::ThreadState {
        thread_id,
        load_id,
        state: Box::new(state),
    });
    harness.run();
}

/// Picks the hit on `message` of `thread` in the palette.
pub fn jump(harness: &mut Harness<'_, Shell>, thread: &Thread, message: &MessageId) {
    open(harness);
    type_text(harness, "remark");
    let found = MessageMatch {
        message_id: message.clone(),
        ..hit(thread, "remark")
    };
    answer(harness, "remark", vec![found]);
    // The hit is the last row.
    press(harness, Key::ArrowUp);
    press(harness, Key::Enter);
}
