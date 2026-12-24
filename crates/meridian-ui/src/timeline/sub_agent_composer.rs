//! Writing to one sub-agent and stopping it: the box at the bottom of the
//! panel that shows it, and what the user has typed there.

use super::TimelineContext;
use super::subagent::Phase;
use crate::client::{ClientCommand, ClientUpdate};
use crate::composer::{RoundGlyph, round_button, show_draft_error};
use crate::emoji::cluster::{self, Editable};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::text::{CCursor, CCursorRange};
use egui::{
    Align, CornerRadius, Frame, Id, Key, KeyboardShortcut, Layout, Margin, Modifiers, Panel,
    RichText, Stroke, TextEdit, Ui, vec2,
};
use meridian_core::domain::{TurnItem, TurnItemStatus};
use meridian_core::ids::{ThreadId, TurnItemId};
use meridian_core::orchestration::DomainEventKind;
use std::collections::HashMap;

/// Keeps a message that came back apart from what was typed since.
const BETWEEN: &str = "\n\n";

/// What the user can do with the sub-agents of the thread now.
pub struct Control<'a> {
    pub(crate) drafts: &'a mut Drafts,
    pub(crate) connected: bool,
    /// A turn runs that can take requests.
    pub(crate) working: bool,
    /// Its agent can stop any sub-agent.
    pub(crate) stops_any: bool,
    /// Its agent takes messages for any sub-agent.
    pub(crate) messages_any: bool,
}

impl<'a> Control<'a> {
    /// For a timeline whose sub-agents are only shown.
    pub fn none(drafts: &'a mut Drafts) -> Self {
        Self {
            drafts,
            connected: false,
            working: false,
            stops_any: false,
            messages_any: false,
        }
    }

    /// Whether the agent can stop the sub-agent that `launch` started.
    pub(super) fn can_stop(&self, launch: &TurnItem) -> bool {
        self.working && (self.stops_any || launch.stoppable())
    }

    /// Whether the sub-agent that `launch` started takes messages.
    pub(super) fn takes_messages(&self, launch: &TurnItem) -> bool {
        self.messages_any || launch.messageable()
    }
}

/// What is typed to each sub-agent, by its launch.
#[derive(Default)]
pub struct Drafts(HashMap<TurnItemId, Draft>);

struct Draft {
    thread_id: ThreadId,
    text: String,
    /// What the next message is sent as. One whose fate is unknown keeps its
    /// id, so sending it again cannot deliver it twice.
    id: TurnItemId,
    sending: Option<String>,
    /// The text that `id` may already have been recorded with.
    unconfirmed: Option<String>,
    error: Option<String>,
    /// The text was put back, so writing goes on after it.
    returned: bool,
}

impl Draft {
    fn new(thread_id: ThreadId) -> Self {
        Self {
            thread_id,
            text: String::new(),
            id: TurnItemId::new(),
            sending: None,
            unconfirmed: None,
            error: None,
            returned: false,
        }
    }

    /// Whether there is anything to lose by closing the box.
    fn is_open(&self) -> bool {
        !self.text.trim().is_empty() || self.sending.is_some()
    }

    fn send(&mut self, text: String) -> TurnItemId {
        if self.unconfirmed.take().is_some_and(|sent| sent != text) {
            self.id = TurnItemId::new();
        }
        self.error = None;
        self.sending = Some(text);
        self.id.clone()
    }

    fn arrived(&mut self) {
        // It was given back to the user. What they wrote after it stays.
        if let Some(sent) = self.unconfirmed.take()
            && let Some(rest) = self.text.strip_prefix(&sent)
            && (rest.is_empty() || rest.starts_with(BETWEEN))
        {
            self.text = rest.trim_start().to_owned();
        }
        self.sending = None;
        self.error = None;
        self.id = TurnItemId::new();
    }

    /// Gives the text back, ahead of what was typed since.
    fn give_back(&mut self, error: String) {
        let Some(sent) = self.sending.take() else {
            return;
        };
        if self.text.trim().is_empty() {
            self.text = sent;
        } else {
            self.text = format!("{sent}{BETWEEN}{}", self.text);
        }
        self.error = Some(error);
        self.returned = true;
    }
}

impl Drafts {
    fn of(&mut self, launch: &TurnItem) -> &mut Draft {
        let draft = self.0.entry(launch.id.clone());
        draft.or_insert_with(|| Draft::new(launch.thread_id.clone()))
    }

    pub(crate) fn forget(&mut self, thread_id: &ThreadId) {
        self.0.retain(|_, draft| draft.thread_id != *thread_id);
    }

    pub(crate) fn observe(&mut self, update: &ClientUpdate) {
        match update {
            ClientUpdate::SubAgentMessageSent { message_id, result } => {
                let mut drafts = self.0.values_mut();
                if let Some(draft) = drafts.find(|draft| draft.id == *message_id) {
                    match result {
                        Ok(()) => draft.arrived(),
                        Err(error) => draft.give_back(sentence(error)),
                    }
                }
            }
            ClientUpdate::Events(events) => {
                for event in events {
                    if let DomainEventKind::TurnItemUpdated { item } = &event.event.kind {
                        self.recorded(item);
                    }
                }
            }
            ClientUpdate::ThreadState { state, .. } => {
                state.turn_items.iter().for_each(|item| self.recorded(item));
            }
            ClientUpdate::Disconnected => {
                for draft in self.0.values_mut() {
                    // An earlier one may still be unconfirmed, and stays so.
                    let Some(sent) = draft.sending.clone() else {
                        continue;
                    };
                    draft.give_back(
                        "Connection lost before the message was confirmed. Send it again after \
                         Meridian reconnects."
                            .into(),
                    );
                    draft.unconfirmed = Some(sent);
                }
            }
            _ => {}
        }
    }

    fn recorded(&mut self, item: &TurnItem) {
        if !item.is_sub_agent_message() {
            return;
        }
        let launch = item.parent_item_id.as_ref();
        if let Some(draft) = launch.and_then(|launch| self.0.get_mut(launch))
            && draft.id == item.id
        {
            draft.arrived();
        }
    }
}

/// The server's reasons are written to follow a colon.
fn sentence(error: &str) -> String {
    let mut letters = error.chars();
    let first = letters.next().map(|letter| letter.to_uppercase());
    let text: String = first.into_iter().flatten().chain(letters).collect();
    if text.ends_with(['.', '!', '?']) {
        text
    } else {
        format!("{text}.")
    }
}

/// Whether a message to the sub-agent could be delivered now.
pub(super) fn can_message(launch: &TurnItem, control: &Control<'_>) -> bool {
    control.takes_messages(launch)
        && control.connected
        && (launch.status == TurnItemStatus::Streaming || launch.is_queued())
        && !launch.stop_requested()
}

pub(super) fn send(launch: &TurnItem, text: String, cx: &mut TimelineContext<'_>) {
    let draft = cx.control.drafts.of(launch);
    let message_id = draft.send(text.clone());
    cx.commands.push(ClientCommand::MessageSubAgent {
        thread_id: launch.thread_id.clone(),
        item_id: launch.id.clone(),
        message_id,
        text,
    });
}

/// Whether the sub-agent's last message has yet to be recorded.
pub(super) fn is_sending(launch: &TurnItem, control: &Control<'_>) -> bool {
    let draft = control.drafts.0.get(&launch.id);
    draft.is_some_and(|draft| draft.sending.is_some())
}

pub(super) fn stop(launch: &TurnItem, cx: &mut TimelineContext<'_>) {
    cx.commands.push(ClientCommand::StopSubAgent {
        thread_id: launch.thread_id.clone(),
        item_id: launch.id.clone(),
    });
}

/// The box, until the sub-agent ends or is stopped. It stays while there is
/// text in it.
pub(super) fn show(ui: &mut Ui, launch: &TurnItem, phase: Phase, cx: &mut TimelineContext<'_>) {
    let draft = cx.control.drafts.0.get(&launch.id);
    let open = draft.is_some_and(Draft::is_open);
    let works = phase.is_live() && phase != Phase::Stopping;
    let offered = works && (cx.control.can_stop(launch) || cx.control.takes_messages(launch));
    if !offered && !open {
        return;
    }
    Panel::bottom("agent-composer")
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().inner_margin(Margin {
            left: 12,
            right: 12,
            top: 4,
            bottom: 12,
        }))
        .show(ui, |ui| composer(ui, launch, phase, cx));
}

fn composer(ui: &mut Ui, launch: &TurnItem, phase: Phase, cx: &mut TimelineContext<'_>) {
    let id = Id::unique(("agent-message", launch.id.as_str()));
    let focused = ui.memory(|memory| memory.has_focus(id));
    let reachable = can_message(launch, &cx.control);
    let can_stop = cx.control.can_stop(launch);
    let takes = cx.control.takes_messages(launch);
    let draft = cx.control.drafts.of(launch);
    let ready = reachable && draft.sending.is_none() && !draft.text.trim().is_empty();
    let mut submit = focused && ui.input_mut(widgets::consume_plain_enter) && ready;
    let focus = widgets::ease(ui, id.with("focus-ring"), focused);
    let frame = Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(
            1.0,
            theme::border_strong().lerp_to_gamma(theme::accent(), focus * 0.55),
        ))
        .corner_radius(CornerRadius::same(theme::RADIUS_XL))
        .inner_margin(Margin {
            left: 8,
            right: 8,
            top: 10,
            bottom: 8,
        });
    let mut stop_clicked = false;
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let note = note(launch, phase, reachable, takes, draft);
        if takes {
            field(ui, id, launch, draft);
        }
        Frame::new()
            .inner_margin(Margin::symmetric(8, 0))
            .show(ui, |ui| show_draft_error(ui, draft.error.as_deref()));
        if takes {
            ui.add_space(8.0);
        }
        let row = vec2(ui.available_width(), 32.0);
        ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if takes {
                submit |= round_button(ui, RoundGlyph::Icon(Icon::ArrowUp), true, ready, "Send")
                    .on_hover_ui(|ui| {
                        widgets::shortcut_tooltip(ui, "Send to this sub-agent", &["↵"]);
                        widgets::shortcut_tooltip(ui, "New line", &["⇧ ↵"]);
                    })
                    .clicked();
            }
            if can_stop && phase.is_live() && phase != Phase::Stopping {
                let label = "Stop this sub-agent";
                stop_clicked =
                    round_button(ui, RoundGlyph::Stop, false, cx.control.connected, label)
                        .on_hover_text("Stop this sub-agent and any it launched")
                        .clicked();
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add_space(8.0);
                let (text, color) = note;
                let text = RichText::new(text).font(theme::body(12.0)).color(color);
                widgets::truncated(ui, text);
            });
        });
    });
    if stop_clicked {
        stop(launch, cx);
    }
    if submit {
        let text = std::mem::take(&mut cx.control.drafts.of(launch).text);
        send(launch, text.trim().to_owned(), cx);
    }
}

/// Who reads the message, or why nobody does.
fn note(
    launch: &TurnItem,
    phase: Phase,
    reachable: bool,
    takes_messages: bool,
    draft: &Draft,
) -> (&'static str, egui::Color32) {
    let text = if draft.sending.is_some() {
        "Sending…"
    } else if phase == Phase::Stopping {
        "Stopping…"
    } else if !takes_messages {
        phase.label()
    } else if !phase.is_live()
        || !(launch.status == TurnItemStatus::Streaming || launch.is_queued())
    {
        "No longer working, so it can’t read this"
    } else if !reachable {
        "Waiting to reconnect"
    } else if launch.is_queued() {
        "It reads this when it starts"
    } else {
        "Reaches it while it works"
    };
    (text, theme::text_faint())
}

fn field(ui: &mut Ui, id: Id, launch: &TurnItem, draft: &mut Draft) {
    egui::ScrollArea::vertical()
        .id_salt(("agent-message-scroll", launch.id.as_str()))
        .max_height(132.0)
        .min_scrolled_height(24.0)
        .show(ui, |ui| {
            let mut text = Editable(&mut draft.text);
            let edit = TextEdit::multiline(&mut text)
                .id(id)
                .frame(Frame::NONE.inner_margin(Margin::symmetric(8, 0)))
                .hint_text(RichText::new("Message this sub-agent…").color(theme::text_faint()))
                .font(theme::body(13.0))
                .text_color(theme::text_strong())
                .desired_rows(1)
                .desired_width(f32::INFINITY)
                .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter));
            let mut output = cluster::show(ui, edit);
            let changed = output.response.response.changed();
            if std::mem::take(&mut draft.returned) {
                let end = CCursor::new(draft.text.chars().count());
                let cursor = &mut output.state.cursor;
                cursor.set_char_range(Some(CCursorRange::one(end)));
                output.state.store(ui.ctx(), id);
            }
            if changed {
                draft.error = None;
            }
        });
}
